#!/usr/bin/env pwsh
# Run the bridge and the app together, as a user would.
#
#   ./scripts/run.ps1                 # start the host, then the app
#   ./scripts/run.ps1 -HostOnly       # headless: host + tray, no window
#   ./scripts/run.ps1 -AppOnly        # app only; it launches the host if needed
#
# The host is the process that owns the lighting. Closing the window leaves it
# running; use the tray menu to quit, or ./scripts/run.ps1 -Stop.

[CmdletBinding()]
param(
    [switch]$HostOnly,
    [switch]$AppOnly,
    [switch]$Stop,
    [string]$SettingsDir = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)

if ($Stop) {
    Get-Process atkbridge-host, ATK.ChromaBridge.App -ErrorAction SilentlyContinue | Stop-Process -Force
    Write-Host "stopped" -ForegroundColor Yellow
    return
}

if (-not $SettingsDir) {
    $SettingsDir = Join-Path $env:LOCALAPPDATA "ATK.ChromaBridge"
}

$hostExe = Join-Path $root "native\target\release\atkbridge-host.exe"
if (-not (Test-Path $hostExe)) { $hostExe = Join-Path $root "native\target\debug\atkbridge-host.exe" }
$appExe = Join-Path $root "src\ATK.ChromaBridge.App\bin\x64\Debug\net10.0-windows10.0.19041.0\ATK.ChromaBridge.App.exe"

if (-not $AppOnly) {
    if (-not (Test-Path $hostExe)) { throw "Build first: ./scripts/build.ps1" }
    Write-Host "host: $hostExe" -ForegroundColor Cyan
    Start-Process -FilePath $hostExe -ArgumentList "--settings-dir", $SettingsDir | Out-Null
    Start-Sleep -Seconds 2
}

if ($HostOnly) {
    Write-Host "Host is running with the tray icon. Use -Stop to quit." -ForegroundColor Green
    return
}

if (-not (Test-Path $appExe)) { throw "Build the app first: ./scripts/build.ps1" }
Write-Host "app : $appExe" -ForegroundColor Cyan
Start-Process -FilePath $appExe | Out-Null
Write-Host "Both processes are running." -ForegroundColor Green
