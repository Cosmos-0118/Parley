# Stop Parley, remove previous build output, compile a fresh release build, and start it.
# Closing the window only hides the app. The process exits from the tray menu, so this
# ends parley.exe and the WebView2 processes that belong to its profile.

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$Root = $PSScriptRoot
$ProfileMarker = '\\Parley\\profiles\\'
$ReleaseExe = Join-Path $Root 'target\release\parley.exe'

function Get-ParleyProcesses {
    @(Get-CimInstance Win32_Process -Filter "Name = 'parley.exe'")
}

function Get-ParleyWebViewProcesses {
    @(Get-CimInstance Win32_Process -Filter "Name = 'msedgewebview2.exe'" |
        Where-Object {
            $_.CommandLine -and $_.CommandLine -match $ProfileMarker
        })
}

function Stop-ProcessTree {
    param([int[]]$ProcessIds)

    foreach ($procId in $ProcessIds) {
        & taskkill.exe /PID $procId /T /F *> $null
    }
}

function Stop-Parley {
    $parley = @(Get-ParleyProcesses)
    $webviews = @(Get-ParleyWebViewProcesses)

    if ($parley.Count -eq 0 -and $webviews.Count -eq 0) {
        Write-Host 'Parley is not running.'
        return
    }

    if ($parley.Count -gt 0) {
        $ids = ($parley | ForEach-Object { $_.ProcessId }) -join ', '
        Write-Host "Stopping Parley ($ids)..."
        Stop-ProcessTree -ProcessIds @($parley | ForEach-Object { [int]$_.ProcessId })
    }

    $orphans = @(Get-ParleyWebViewProcesses)
    if ($orphans.Count -gt 0) {
        $ids = ($orphans | ForEach-Object { $_.ProcessId }) -join ', '
        Write-Host "Stopping leftover WebView2 processes ($ids)..."
        Stop-ProcessTree -ProcessIds @($orphans | ForEach-Object { [int]$_.ProcessId })
    }

    $deadline = (Get-Date).AddSeconds(20)
    do {
        $still = @(Get-ParleyProcesses) + @(Get-ParleyWebViewProcesses)
        if ($still.Count -eq 0) {
            return
        }
        Start-Sleep -Milliseconds 250
    } while ((Get-Date) -lt $deadline)

    $ids = ($still | ForEach-Object { "$($_.Name) $($_.ProcessId)" }) -join ', '
    throw "Parley did not exit ($ids)."
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo was not found on PATH. Install Rust, then run this script again.'
}

Set-Location -LiteralPath $Root

Write-Host 'Stopping Parley...'
Stop-Parley

Write-Host 'Clearing old builds...'
& cargo clean
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}

Write-Host 'Building release...'
& cargo build --release
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}

if (-not (Test-Path -LiteralPath $ReleaseExe)) {
    throw "Build finished but $ReleaseExe is missing."
}

Write-Host 'Starting Parley...'
Start-Process -FilePath $ReleaseExe -WorkingDirectory $Root
Write-Host 'Parley is running.'
