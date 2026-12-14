#requires -RunAsAdministrator
<#
.SYNOPSIS
    Build an isolated Hyper-V lab for testing ATK.VirtualLampArray, and configure
    it so a test-signed kernel driver can actually load there.

.DESCRIPTION
    The host cannot be used for this: its HVCI is on, and turning that off is not
    on the table. So the driver is tested in a throwaway VM instead, where
    disabling HVCI and enabling test signing harms nothing outside the VM.

    The VM image is Microsoft's Windows 11 development environment VHDX. Using a
    prebuilt image avoids an unattended Windows install, which would need an ISO
    the machine does not have.

.NOTES
    Everything this script changes is inside D:\lab and inside the VM.
    It does not touch the host's DeviceGuard, Secure Boot or BCD.
#>
[CmdletBinding()]
param(
    [string]$LabRoot = 'D:\lab',
    [string]$VmName = 'ATKLampLab',
    [int]$MemoryGB = 8,
    [int]$ProcessorCount = 4,
    [string]$SwitchName = 'Default Switch',
    [switch]$ConfigureGuest
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

function Say($message) { Write-Host "[lab] $message" -ForegroundColor Cyan }
function Die($message) { Write-Host "[lab] ERROR: $message" -ForegroundColor Red; exit 1 }

# ---------------------------------------------------------------- preconditions
Say 'checking host'
if (-not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
        ).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Die 'this script must run elevated'
}
if ((Get-WindowsOptionalFeature -Online -FeatureName Microsoft-Hyper-V-All).State -ne 'Enabled') {
    Die 'Hyper-V is not enabled'
}
if ((Get-Service vmms).Status -ne 'Running') {
    Die 'the Hyper-V management service is not running'
}

# ------------------------------------------------------------------- the image
$zip = Join-Path $LabRoot 'WinDev2407Eval.HyperV.zip'
if (-not (Test-Path $zip)) { Die "missing $zip - download aka.ms/windev_VM_hyperv first" }

$expected = 23299441890L
$actual = (Get-Item $zip).Length
if ($actual -ne $expected) {
    # A short file extracts a directory tree fine and then fails on the first
    # real read. Check the size before trusting the archive.
    Die "image is $actual bytes, expected $expected - the download is incomplete"
}
Say "image size OK ($([math]::Round($actual/1GB,2)) GB)"

$vhd = Get-ChildItem $LabRoot -Filter '*.vhdx' -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $vhd) {
    Say 'extracting the VHDX (this takes a while)'
    Expand-Archive -LiteralPath $zip -DestinationPath $LabRoot -Force
    $vhd = Get-ChildItem $LabRoot -Filter '*.vhdx' -Recurse | Select-Object -First 1
    if (-not $vhd) { Die 'the archive contained no .vhdx' }
    Say 'extracted; the zip can be deleted to get the space back'
} else {
    Say "already extracted: $($vhd.FullName)"
}

# -------------------------------------------------------------------- the VM
$vm = Get-VM -Name $VmName -ErrorAction SilentlyContinue
if ($vm) {
    Say "VM $VmName already exists (state $($vm.State)); leaving it alone"
} else {
    Say "creating VM $VmName"
    $vm = New-VM -Name $VmName `
        -MemoryStartupBytes ($MemoryGB * 1GB) `
        -VHDPath $vhd.FullName `
        -SwitchName $SwitchName `
        -Generation 2

    # The development-environment VHDX ships as a fixed disk. Copying it into the
    # VM's own file means the download can be deleted and the VM can be thrown
    # away without touching the original.
    Set-VMProcessor -VMName $VmName -Count $ProcessorCount
    Set-VMMemory -VMName $VmName -DynamicMemoryEnabled $true `
        -MinimumBytes 2GB -MaximumBytes ($MemoryGB * 1GB)
    Set-VMFirmware -VMName $VmName -EnableSecureBoot Off
    Say 'Secure Boot disabled in the VM, which test signing requires'
}

# --------------------------------------------------------------- guest config
if ($ConfigureGuest) {
    Say 'waiting for the guest to report an address'
    $deadline = (Get-Date).AddMinutes(15)
    $ip = $null
    while ((Get-Date) -lt $deadline) {
        $ip = (Get-VMNetworkAdapter -VMName $VmName).IpAddresses |
              Where-Object { $_ -match '^\d+\.\d+\.\d+\.\d+$' -and $_ -notmatch '^169\.254\.' } |
              Select-Object -First 1
        if ($ip) { break }
        Start-Sleep -Seconds 10
    }
    if (-not $ip) { Die 'the guest never reported an address; is it running and on the Default Switch?' }
    Say "guest address: $ip"
    Say 'guest-side changes must run inside the VM: see docs/lab-runbook.md'
}

Say 'done'
Write-Host @"

VM:        $VmName
Switch:    $SwitchName
VHDX:      $($vhd.FullName)
Next:      Start-VM -Name $VmName ; vmconnect localhost $VmName
           then follow docs/lab-runbook.md inside the guest
"@ -ForegroundColor Yellow
