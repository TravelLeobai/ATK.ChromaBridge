#Requires -Version 5.1
<#
.SYNOPSIS
    Install the ATK.ChromaBridge virtual LampArray.

.DESCRIPTION
    Stages the driver package with pnputil, then creates the root-enumerated
    device with devcon (which the WDK/EWDK provides).  Both tools are needed:
    pnputil can stage and delete a package but cannot create a devnode, and
    there is no in-box replacement for "create this root device".

    Nothing here disables a security feature and nothing loads a driver into the
    kernel by trickery: the package must be signed in a way the machine accepts
    (see ../BUILD.md).

.PARAMETER InfPath
    Path to ATK.VirtualLampArray.inf.  Defaults to ..\driver\ATK.VirtualLampArray.inf.

.PARAMETER DevconPath
    Path to devcon.exe.  Defaults to a search next to this script, in the
    Windows Kits, and on PATH.

.PARAMETER SkipSignatureCheck
    Do not fail early when the package is unsigned.  The install may still fail
    later; this only changes when you find out.

.EXAMPLE
    .\install.ps1
    .\install.ps1 -InfPath D:\build\driver\ATK.VirtualLampArray.inf -DevconPath D:\ewdk\Tools\x64\devcon.exe
#>
[CmdletBinding()]
param(
    [string]$InfPath,
    [string]$DevconPath,
    [switch]$SkipSignatureCheck
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'AtkVlamp.Common.ps1')

Assert-AtkAdministrator
$InfPath = Resolve-AtkInfPath -Explicit $InfPath
$InfDir  = Split-Path -Parent $InfPath
$SysPath = Join-Path $InfDir $script:AtkSysName
$CatPath = Join-Path $InfDir 'ATK.VirtualLampArray.cat'

Write-AtkStep "package: $InfPath"

if (-not (Test-Path -LiteralPath $SysPath)) {
    throw @"
$script:AtkSysName is not next to the INF.
Build it first (see BUILD.md), then run this script against the build output:
    msbuild ATK.VirtualLampArray.sln /p:Configuration=Release /p:Platform=x64
"@
}

if (-not $SkipSignatureCheck) {
    if (-not (Test-Path -LiteralPath $CatPath)) {
        Write-AtkWarn 'no catalog next to the INF; the install will probably be refused.'
        Write-AtkWarn 'build the package (Inf2Cat + signtool) or pass -SkipSignatureCheck.'
    } else {
        $signature = Get-AuthenticodeSignature -LiteralPath $CatPath
        if ($signature.Status -ne 'Valid') {
            Write-AtkWarn ('catalog signature status: ' + $signature.Status)
            Write-AtkWarn 'a non-Valid catalog needs test signing enabled, or a real signing chain.'
        } else {
            Write-AtkOk ('catalog signature valid (' + $signature.SignerCertificate.Subject + ')')
        }
    }
}

# ---------------------------------------------------------------------------
# 1. Stage the driver package
# ---------------------------------------------------------------------------

Write-AtkStep 'staging the driver package with pnputil'
$addOutput = & pnputil.exe /add-driver $InfPath /install 2>&1
$addExit   = $LASTEXITCODE
foreach ($line in $addOutput) { Write-Host ('    ' + $line) }
if ($addExit -ne 0) {
    throw "pnputil /add-driver failed with exit code $addExit. See the text above."
}
Write-AtkOk 'package staged'

# ---------------------------------------------------------------------------
# 2. Create the root-enumerated device
# ---------------------------------------------------------------------------

$existing = Get-AtkInstances
if ($existing.Count -gt 0) {
    $existingIds = (($existing | ForEach-Object { $_.InstanceId }) -join ', ')
    Write-AtkStep ('device already present: ' + $existingIds)
    Write-AtkStep 're-staged the package; the existing device picks it up on restart'
} else {
    $devcon = Resolve-AtkDevcon -Explicit $DevconPath
    if (-not $devcon) {
        throw @"
devcon.exe was not found, and it is the only supported way to create a
root-enumerated device from a script.

Three ways forward:
  1. Copy devcon.exe (WDK/EWDK, Tools\<arch>\devcon.exe) next to this script,
     or pass -DevconPath.
  2. Run it yourself:
         devcon.exe install "$InfPath" $script:AtkHardwareId
  3. Use the GUI: Device Manager -> Action -> Add legacy hardware -> Next ->
     "Install the hardware that I manually select" -> Show All Devices ->
     Have Disk -> browse to "$InfPath"
"@
    }

    Write-AtkStep ('creating ' + $script:AtkHardwareId + ' with ' + $devcon)
    $install = & $devcon install $InfPath $script:AtkHardwareId 2>&1
    $installExit = $LASTEXITCODE
    foreach ($line in $install) { Write-Host ('    ' + $line) }
    if ($installExit -ne 0) {
        throw "devcon install failed with exit code $installExit."
    }
}

# ---------------------------------------------------------------------------
# 3. Verify -- a device that installed but did not start is not installed
# ---------------------------------------------------------------------------

Write-AtkStep 'verifying'
Start-Sleep -Seconds 2

$instances = Get-AtkInstances
if ($instances.Count -eq 0) {
    throw "no device instance matching $script:AtkHardwareId was created."
}

$failed = $false
foreach ($device in $instances) {
    Write-Host ('    ' + $device.InstanceId + '  status=' + $device.Status + '  problem=' + $device.ProblemCode)
    if ($device.Status -ne 'OK') {
        $failed = $true
    }
}

$instanceIds = @($instances | ForEach-Object { $_.InstanceId })
$hidChildren = Get-AtkHidChildren -ParentInstanceIds $instanceIds
if ($hidChildren.Count -eq 0) {
    Write-AtkWarn 'no HID child device is visible: the virtual LampArray is not enumerating.'
    Write-AtkWarn 'check that vhf is in the device lower filters and that the driver is running.'
} else {
    foreach ($child in $hidChildren) {
        Write-AtkOk ('HID child: ' + $child.InstanceId)
    }
}

$service = Get-Service -Name $script:AtkServiceName -ErrorAction SilentlyContinue
if ($service) {
    Write-Host ('    service ' + $script:AtkServiceName + ': ' + $service.Status)
} else {
    Write-AtkWarn ('service ' + $script:AtkServiceName + ' is not registered')
}

Write-Host ''
Write-AtkOk ('device name : ' + $script:AtkDeviceName)
Write-Host ('    container   : ' + $script:AtkContainerId)
Write-Host ('    interface   : ' + $script:AtkInterfaceId)
Write-Host '    The bridge finds the device by the interface GUID above, not by name.'

if ($failed) {
    Write-Host ''
    Write-AtkWarn 'the device exists but has not started (Status is not OK).'
    Write-AtkWarn 'usual causes: unsigned driver, KMDF version newer than the OS, vhf.sys missing.'
    exit 1
}

Write-Host ''
Write-AtkOk 'installed. Settings -> Personalization -> Dynamic Lighting should list it.'
