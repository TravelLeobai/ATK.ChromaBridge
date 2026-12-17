#!/usr/bin/env pwsh
# Build the whole product: the Rust background core, the diagnostics CLI, and
# the WinUI 3 app.
#
#   ./scripts/build.ps1              # debug
#   ./scripts/build.ps1 -Release     # release, ready to run from any folder
#
# Requires: Rust (stable, MSVC toolchain), a .NET 10 or 11 SDK, and the
# Windows App SDK, which comes from NuGet.
#
# The .NET SDK does not have to be on PATH: set DOTNET_ROOT, or let the script
# find it in the usual places.

[CmdletBinding()]
param(
    [switch]$Release,
    [string]$DotnetRoot = "",
    [string]$Configuration = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
if (-not $Configuration) { $Configuration = if ($Release) { "Release" } else { "Debug" } }

function Find-Dotnet {
    param([string]$Explicit)
    if ($Explicit) { return $Explicit }
    if ($env:DOTNET_ROOT -and (Test-Path (Join-Path $env:DOTNET_ROOT "dotnet.exe"))) {
        return $env:DOTNET_ROOT
    }
    foreach ($candidate in @("D:\dotnet", "C:\Program Files\dotnet", "$env:LOCALAPPDATA\Microsoft\dotnet")) {
        if (Test-Path (Join-Path $candidate "dotnet.exe")) { return $candidate }
    }
    $command = Get-Command dotnet -ErrorAction SilentlyContinue
    if ($command) { return (Split-Path -Parent $command.Source) }
    throw "No .NET SDK found. Install one, or pass -DotnetRoot."
}

$dotnetDir = Find-Dotnet -Explicit $DotnetRoot
$env:DOTNET_ROOT = $dotnetDir
$env:PATH = "$dotnetDir;$env:PATH"
if (-not $env:NUGET_PACKAGES) { $env:NUGET_PACKAGES = Join-Path (Split-Path -Qualifier $root) "nuget-packages" }

Write-Host "dotnet : $dotnetDir" -ForegroundColor Cyan
& "$dotnetDir\dotnet.exe" --version

Write-Host "`n=== Rust: $Configuration ===" -ForegroundColor Cyan
$cargoProfile = if ($Release) { @("--release") } else { @() }
Push-Location (Join-Path $root "native")
try {
    & cargo build @cargoProfile -p bridge-host -p atkbridge-cli -p bridge-ui
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
}
finally { Pop-Location }

Write-Host "`n=== .NET: $Configuration ===" -ForegroundColor Cyan
& "$dotnetDir\dotnet.exe" build (Join-Path $root "src\ATK.ChromaBridge.App\ATK.ChromaBridge.App.csproj") `
    -c $Configuration -p:Platform=x64
if ($LASTEXITCODE -ne 0) { throw "the WinUI app did not build" }

# Put the host beside the app so a plain launch works without a publish step.
$nativeOut = Join-Path $root ("native\target\" + $(if ($Release) { "release" } else { "debug" }))
$appOut = Join-Path $root ("src\ATK.ChromaBridge.App\bin\x64\$Configuration\net10.0-windows10.0.19041.0")
if (Test-Path $appOut) {
    Copy-Item (Join-Path $nativeOut "atkbridge-host.exe") $appOut -Force
    Copy-Item (Join-Path $nativeOut "atkbridge.exe") $appOut -Force
    # The foreground UI is the rust-reactor app now; the host looks for it
    # first. The WinUI/C# app stays beside it as the legacy tray panel host.
    Copy-Item (Join-Path $nativeOut "atkbridge-ui.exe") $appOut -Force
}

Write-Host "`nBuild complete." -ForegroundColor Green
Write-Host "  host   : $nativeOut\atkbridge-host.exe"
Write-Host "  cli    : $nativeOut\atkbridge.exe"
Write-Host "  ui     : $nativeOut\atkbridge-ui.exe"
Write-Host "  app    : $appOut\ATK.ChromaBridge.App.exe"
