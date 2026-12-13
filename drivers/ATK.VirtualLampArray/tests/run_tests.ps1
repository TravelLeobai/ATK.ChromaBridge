#Requires -Version 5.1
<#
.SYNOPSIS
    Build and run the host-side wire-format tests.

.DESCRIPTION
    These tests need no driver, no WDK and no device: they compile the same
    driver/AtkLampProtocol.c the kernel driver links, together with
    tests/test_vectors.cpp, and check

      * the report descriptor's structure (report sizes, report IDs,
        collections, "lighting only", hash),
      * every vector in tests/vectors.json (valid, truncated, out-of-range and
        unknown report IDs), including a sweep that truncates a report one byte
        at a time and requires an error at every length,
      * the 63/126 lamp geometry tables,
      * the feature-report encoders.

    Any C++17 compiler will do.  The script prefers cl.exe when it is on PATH
    (an EWDK or Developer Command Prompt), then falls back to g++ or clang++.

.PARAMETER Compiler
    Explicit compiler path.

.PARAMETER Keep
    Leave the built binary in the temp directory instead of deleting it.

.EXAMPLE
    .\run_tests.ps1
    .\run_tests.ps1 -Compiler 'C:\Program Files\LLVM\bin\clang++.exe'
#>
[CmdletBinding()]
param(
    [string]$Compiler,
    [switch]$Keep
)

$ErrorActionPreference = 'Stop'

$testsDir     = $PSScriptRoot
$driverDir    = Join-Path (Split-Path -Parent $testsDir) 'driver'
$descriptorDir = Join-Path (Split-Path -Parent $testsDir) 'descriptor'
$testSource   = Join-Path $testsDir 'test_vectors.cpp'
$protoSource  = Join-Path $driverDir 'AtkLampProtocol.c'

foreach ($path in @($testSource, $protoSource, $descriptorDir)) {
    if (-not (Test-Path -LiteralPath $path)) {
        throw "missing: $path"
    }
}

$outDir = Join-Path ([System.IO.Path]::GetTempPath()) 'atk-lamparray-tests'
if (-not (Test-Path -LiteralPath $outDir)) {
    New-Item -ItemType Directory -Path $outDir | Out-Null
}
$exeName = 'atk_lamp_test.exe'
$exePath = Join-Path $outDir $exeName
if (Test-Path -LiteralPath $exePath) { Remove-Item -LiteralPath $exePath -Force }

function Resolve-Compiler {
    param([string]$Explicit)

    if ($Explicit) {
        if (-not (Test-Path -LiteralPath $Explicit)) { throw "compiler not found: $Explicit" }
        return (Resolve-Path -LiteralPath $Explicit).Path
    }
    foreach ($name in @('cl.exe', 'g++.exe', 'clang++.exe')) {
        $command = Get-Command $name -ErrorAction SilentlyContinue
        if ($command) { return $command.Source }
    }
    return $null
}

$compilerPath = Resolve-Compiler -Explicit $Compiler
if (-not $compilerPath) {
    Write-Warning @'
No C++ compiler found on PATH.

Any of these works:
  * an EWDK "Build Environment" window (cl.exe),
  * a Visual Studio Developer Command Prompt (cl.exe),
  * g++ / clang++ (MSYS2, LLVM, or WSL if the sources are reachable).

The tests do not need the WDK, so a plain desktop compiler is enough.
'@
    exit 2
}

$compilerName = [System.IO.Path]::GetFileName($compilerPath)
Write-Host ("compiler : " + $compilerPath)

if ($compilerName -ieq 'cl.exe') {
    $arguments = @(
        '/nologo', '/EHsc', '/W4', '/std:c++17', '/permissive-',
        ('/I' + $driverDir), ('/I' + $descriptorDir),
        ('/Fe:' + $exePath),
        $testSource, $protoSource
    )
    Write-Host 'building with cl.exe'
} else {
    $arguments = @(
        '-std=c++17', '-Wall', '-Wextra', '-Werror', '-O1',
        '-I' + $driverDir, '-I' + $descriptorDir,
        '-o', $exePath,
        $testSource, $protoSource
    )
    Write-Host ("building with " + $compilerName)
}

Push-Location $outDir
try {
    & $compilerPath @arguments
    $buildExit = $LASTEXITCODE
} finally {
    Pop-Location
}

if ($buildExit -ne 0) {
    throw "the compiler exited $buildExit"
}
if (-not (Test-Path -LiteralPath $exePath)) {
    throw 'the compiler reported success but produced no binary'
}

Write-Host ''
& $exePath
$runExit = $LASTEXITCODE

if (-not $Keep) {
    Remove-Item -LiteralPath $exePath -Force -ErrorAction SilentlyContinue
}

if ($runExit -eq 0) {
    Write-Host ''
    Write-Host 'all checks passed' -ForegroundColor Green
}
exit $runExit
