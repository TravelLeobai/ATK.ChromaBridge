#Requires -Version 5.1
<#
.SYNOPSIS
    Remove the ATK.ChromaBridge virtual LampArray completely.

.DESCRIPTION
    Removes every device instance (including non-present ones), then deletes the
    driver package so no orphaned oemNN.inf is left behind.  Re-running it is
    safe: when there is nothing to do it says so and exits 0.

    Order matters.  A package cannot be deleted while a device still claims it,
    and a device cannot be removed while its package is being deleted, so the
    devnodes go first.

.PARAMETER Force
    Do not ask for confirmation.

.PARAMETER DevconPath
    Path to devcon.exe, used only when pnputil in this Windows build has no
    /remove-device.
#>
[CmdletBinding()]
param(
    [switch]$Force,
    [string]$DevconPath
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'AtkVlamp.Common.ps1')

Assert-AtkAdministrator

$instances = Get-AtkInstances
$published = Get-AtkPublishedDriverName

if ($instances.Count -eq 0 -and -not $published) {
    Write-AtkOk 'nothing to remove: no device instance and no driver package.'
    exit 0
}

Write-Host ("device instances : " + $instances.Count)
foreach ($device in $instances) {
    Write-Host ("    {0}  status={1}" -f $device.InstanceId, $device.Status)
}
Write-Host ("driver package   : " + $(if ($published) { $published } else { '(none found)' }))

if (-not $Force) {
    $answer = Read-Host 'Remove the device and the driver package? [y/N]'
    if ($answer -notmatch '^(y|yes)$') {
        Write-Host 'cancelled.'
        exit 0
    }
}

# ---------------------------------------------------------------------------
# 1. Remove every device instance
# ---------------------------------------------------------------------------

$removed = New-Object System.Collections.Generic.List[string]

foreach ($device in $instances) {
    $instanceId = $device.InstanceId
    Write-AtkStep "removing $instanceId"

    # pnputil /remove-device exists on Windows 11 and late Windows 10.
    $pnputilRemove = & pnputil.exe /remove-device $instanceId 2>&1
    $exit = $LASTEXITCODE
    if ($exit -ne 0) {
        Write-AtkWarn ("pnputil /remove-device exited $exit; trying devcon")
        $devcon = Resolve-AtkDevcon -Explicit $DevconPath
        if ($devcon) {
            & $devcon remove $script:AtkHardwareId 2>&1 | ForEach-Object { Write-Host ('    ' + $_) }
        } else {
            Write-AtkWarn 'devcon.exe not found; that instance may have to be removed by hand.'
        }
    } else {
        $pnputilRemove | ForEach-Object { Write-Host ('    ' + $_) }
    }
    $removed.Add($instanceId)
}

Start-Sleep -Seconds 1

# Non-present instances: a device removed while its package was mid-update can
# leave a phantom that shows up again after a rescan.
$leftover = Get-AtkInstances
if ($leftover.Count -gt 0) {
    Write-AtkStep 'clearing phantom instances'
    $devcon = Resolve-AtkDevcon -Explicit $DevconPath
    if ($devcon) {
        & $devcon remove $script:AtkHardwareId 2>&1 | ForEach-Object { Write-Host ('    ' + $_) }
    }
    & pnputil.exe /scan-devices 2>&1 | ForEach-Object { Write-Host ('    ' + $_) }
}

# ---------------------------------------------------------------------------
# 2. Delete the driver package
# ---------------------------------------------------------------------------

$published = Get-AtkPublishedDriverName
if ($published) {
    Write-AtkStep "deleting driver package $published"
    $delete = & pnputil.exe /delete-driver $published /uninstall /force 2>&1
    $exit = $LASTEXITCODE
    $delete | ForEach-Object { Write-Host ('    ' + $_) }
    if ($exit -ne 0) {
        Write-AtkWarn "pnputil /delete-driver exited $exit. If devices were still bound, remove them and retry."
    }
} else {
    Write-AtkStep 'no published package to delete'
}

$service = Get-Service -Name $script:AtkServiceName -ErrorAction SilentlyContinue
if ($service) {
    Write-AtkWarn ("service " + $script:AtkServiceName + ' is still registered; it is removed with the package,')
    Write-AtkWarn 'or with: sc.exe delete ATKVLamp'
}

# ---------------------------------------------------------------------------
# 3. Verify -- an uninstall that leaves a devnode behind is not an uninstall
# ---------------------------------------------------------------------------

Start-Sleep -Seconds 1
$remaining = Get-AtkInstances
$remainingPackage = Get-AtkPublishedDriverName

$ok = $true
if ($remaining.Count -gt 0) {
    $ok = $false
    Write-AtkWarn 'these instances are still present:'
    foreach ($device in $remaining) {
        Write-AtkWarn ("    {0}  status={1}" -f $device.InstanceId, $device.Status)
    }
}
if ($remainingPackage) {
    $ok = $false
    Write-AtkWarn ("driver package still present: " + $remainingPackage)
}

if ($ok) {
    Write-AtkOk 'removed: no device instance and no driver package remain.'
    Write-Host '    The container ' + $script:AtkContainerId + ' may still exist in the registry with no device.'
    Write-Host '    That is inert; Windows cleans it up when no device references it.'
    exit 0
}

Write-Host ''
Write-AtkWarn 'residue remains. Reboot and run this script again; a device that was'
Write-AtkWarn 'mid-removal when the driver package went away is the usual reason.'
exit 1
