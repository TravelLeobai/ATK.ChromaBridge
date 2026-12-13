#!/usr/bin/env pwsh
# Run every automated check this repo has, and say plainly which ones need
# hardware that is not here.
#
#   ./scripts/test.ps1
#
# Exit code 0 means the software checks passed. It does NOT mean the keyboard
# works: nothing in this script can touch a board that is not plugged in.

[CmdletBinding()]
param(
    [string]$DotnetRoot = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)

function Find-Dotnet {
    param([string]$Explicit)
    if ($Explicit) { return $Explicit }
    if ($env:DOTNET_ROOT -and (Test-Path (Join-Path $env:DOTNET_ROOT "dotnet.exe"))) { return $env:DOTNET_ROOT }
    foreach ($candidate in @("D:\dotnet", "C:\Program Files\dotnet", "$env:LOCALAPPDATA\Microsoft\dotnet")) {
        if (Test-Path (Join-Path $candidate "dotnet.exe")) { return $candidate }
    }
    $command = Get-Command dotnet -ErrorAction SilentlyContinue
    if ($command) { return (Split-Path -Parent $command.Source) }
    return $null
}

$failures = @()

Write-Host "=== Rust unit tests ===" -ForegroundColor Cyan
Push-Location (Join-Path $root "native")
try {
    & cargo test --workspace --quiet
    if ($LASTEXITCODE -ne 0) { $failures += "cargo test" }
}
finally { Pop-Location }

Write-Host "`n=== Device definitions ===" -ForegroundColor Cyan
$cli = Join-Path $root "native\target\debug\atkbridge.exe"
if (Test-Path $cli) {
    & $cli validate
    if ($LASTEXITCODE -ne 0) { $failures += "device definition validation" }
}
else {
    Write-Host "atkbridge.exe not built yet; skipping" -ForegroundColor Yellow
}

Write-Host "`n=== Simulated pipeline benchmark ===" -ForegroundColor Cyan
if (Test-Path $cli) {
    & $cli benchmark --mock
}

Write-Host "`n=== Chroma stack on this machine ===" -ForegroundColor Cyan
if (Test-Path $cli) {
    & $cli chroma
}

$dotnetDir = Find-Dotnet -Explicit $DotnetRoot
if ($dotnetDir) {
    Write-Host "`n=== WinUI app build ===" -ForegroundColor Cyan
    $env:DOTNET_ROOT = $dotnetDir
    $env:PATH = "$dotnetDir;$env:PATH"
    & "$dotnetDir\dotnet.exe" build (Join-Path $root "src\ATK.ChromaBridge.App\ATK.ChromaBridge.App.csproj") `
        -c Debug -p:Platform=x64 --nologo -v quiet
    if ($LASTEXITCODE -ne 0) { $failures += "WinUI app build" }
}
else {
    Write-Host "no .NET SDK found; skipping the app build" -ForegroundColor Yellow
    $failures += "WinUI app build (no SDK)"
}

Write-Host "`n=== Not covered by this script ===" -ForegroundColor Yellow
Write-Host @"
  * Any real ATK keyboard behaviour. FUZZY63 V2 has never been connected.
  * LED order, upper/lower assignment, and the per-key write index.
  * The achievable LED write rate over the real configuration endpoint.
  * GPU screen capture on this machine (the sampler may fall back to the
    simulator; the overview page says which one is running).
  * The ChromaLink broadcast callback (needs a Razer-issued AppID).
"@

if ($failures.Count -gt 0) {
    Write-Host "`nFAILED: $($failures -join ', ')" -ForegroundColor Red
    exit 1
}

Write-Host "`nAll software checks passed." -ForegroundColor Green
exit 0
