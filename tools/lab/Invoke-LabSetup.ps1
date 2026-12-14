#requires -RunAsAdministrator
<#
    One elevated run that takes the lab from "VHDX on disk" to "VM booted and
    configured to accept a test-signed driver".

    Written as a single script on purpose: every separate Start-Process -Verb
    RunAs pops another UAC prompt, and a pipeline split across several of those
    stalls the moment nobody is at the keyboard to click Yes.
#>
[CmdletBinding()]
param(
    [string]$LabRoot = 'D:\lab',
    [string]$VmName  = 'ATKLampLab',
    [int]$MemoryGB   = 8,
    [int]$CpuCount   = 4,
    [string]$SwitchName = 'Default Switch'
)

$ErrorActionPreference = 'Stop'
$log = Join-Path $LabRoot 'lab-setup.log'
function Say($m) {
    $line = "[{0:HH:mm:ss}] {1}" -f (Get-Date), $m
    Write-Host $line
    Add-Content -Path $log -Value $line
}
"=== lab setup started $(Get-Date -Format o) ===" | Set-Content $log

# ---------------------------------------------------------------- preconditions
if (-not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
        ).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Say 'not elevated'; exit 1
}
if ((Get-Service vmms).Status -ne 'Running') { Say 'vmms not running'; exit 1 }
Say 'elevated, Hyper-V service running'

$vhd = Join-Path $LabRoot 'WinDev2407Eval.vhdx'
if (-not (Test-Path $vhd)) { Say "missing $vhd"; exit 1 }
$vhdGB = [math]::Round((Get-Item $vhd).Length / 1GB, 2)
Say "VHDX present: $vhdGB GB"
if ($vhdGB -lt 41) { Say 'VHDX looks truncated; expected 41.75 GB'; exit 1 }

# -------------------------------------------------------------------- the VM
$vm = Get-VM -Name $VmName -ErrorAction SilentlyContinue
if ($vm) {
    Say "VM $VmName already exists, state=$($vm.State)"
} else {
    Say "creating $VmName"
    try {
        New-VM -Name $VmName -MemoryStartupBytes ($MemoryGB * 1GB) `
            -VHDPath $vhd -SwitchName $SwitchName -Generation 2 | Out-Null
        Say 'VM created'
    } catch {
        # The development VHDX ships read-only; Hyper-V refuses to attach it
        # until the attribute is cleared.
        Say "create failed: $($_.Exception.Message) - clearing read-only and retrying"
        Set-ItemProperty -Path $vhd -Name IsReadOnly -Value $false
        New-VM -Name $VmName -MemoryStartupBytes ($MemoryGB * 1GB) `
            -VHDPath $vhd -SwitchName $SwitchName -Generation 2 | Out-Null
        Say 'VM created on retry'
    }
    Set-VMProcessor -VMName $VmName -Count $CpuCount
    Set-VMFirmware -VMName $VmName -EnableSecureBoot Off
    Say "configured: $CpuCount vCPU, Secure Boot off (test signing needs it)"
}

# ------------------------------------------------------------------- boot it
if ((Get-Item $LabRoot).Attributes -band [IO.FileAttributes]::Compressed) {
    Say "clearing NTFS compression on $LabRoot"
    & compact.exe /u $LabRoot | Out-Null
}
if ((Get-Item $vhd).Attributes -band [IO.FileAttributes]::Compressed) {
    Say "uncompressing $vhd (Hyper-V refuses compressed VHDX)"
    & compact.exe /u $vhd
    if ($LASTEXITCODE -ne 0) { Say "compact /u failed ($LASTEXITCODE)"; exit 1 }
}

$vm = Get-VM -Name $VmName
if ($vm.State -ne 'Running') {
    Say 'starting the VM'
    Start-VM -Name $VmName
}
Say 'waiting for the guest to answer (PowerShell Direct)'

$deadline = (Get-Date).AddMinutes(20)
$session = $null

# The Windows development VHDX ships one fixed local administrator. Trying it
# first avoids an interactive prompt, which is what stalled the first attempt: a
# credential dialog nobody is sitting in front of blocks the whole pipeline.
$candidates = @(
    @{ User = 'User';          Password = 'Passw0rd!' },
    @{ User = 'User';          Password = 'password'  },
    @{ User = 'Administrator'; Password = 'Passw0rd!' }
)

while ((Get-Date) -lt $deadline -and -not $session) {
    Start-Sleep -Seconds 15
    foreach ($c in $candidates) {
        $secure = ConvertTo-SecureString $c.Password -AsPlainText -Force
        $cred = New-Object System.Management.Automation.PSCredential($c.User, $secure)
        try {
            $session = New-PSSession -VMName $VmName -Credential $cred -ErrorAction Stop
            Say "guest session established as $($c.User)"
            break
        } catch {
            $why = $_.Exception.Message.Split("`n")[0]
            Say "guest not ready as $($c.User): $why"
        }
    }
}

if (-not $session) {
    Say 'no guest session; VM is running but unconfigured. Log in with vmconnect and see docs/lab-runbook.md'
    exit 0
}

# ---------------------------------------------------------- configure the guest
Say 'guest: turning off HVCI and enabling test signing'
Invoke-Command -Session $session -ScriptBlock {
    # VHF drivers cannot be test-signed while HVCI is on. This is a throwaway VM,
    # so the usual objection does not apply; the host is untouched.
    $dg = 'HKLM:\SYSTEM\CurrentControlSet\Control\DeviceGuard'
    if (Test-Path $dg) {
        New-ItemProperty -Path $dg -Name EnableVirtualizationBasedSecurity -Value 0 -PropertyType DWord -Force | Out-Null
    }
    $hvci = 'HKLM:\SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity'
    if (Test-Path $hvci) {
        New-ItemProperty -Path $hvci -Name Enabled -Value 0 -PropertyType DWord -Force | Out-Null
    }
    bcdedit /set testsigning on | Out-Null
    bcdedit /set nointegritychecks off | Out-Null
    'guest configured'
}

Say 'guest: creating a self-signed cert and trusting it'
Invoke-Command -Session $session -ScriptBlock {
    $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=ATK ChromaBridge Lab' `
        -CertStoreLocation Cert:\LocalMachine\My
    $root = New-Object System.Security.Cryptography.X509Certificates.X509Store 'Root','LocalMachine'
    $root.Open('ReadWrite'); $root.Add($cert); $root.Close()
    $pub = New-Object System.Security.Cryptography.X509Certificates.X509Store 'TrustedPublisher','LocalMachine'
    $pub.Open('ReadWrite'); $pub.Add($cert); $pub.Close()
    $cert.Thumbprint
}

Say 'guest: rebooting to apply'
Invoke-Command -Session $session -ScriptBlock { Restart-Computer -Force } -ErrorAction SilentlyContinue

Say 'done - after the guest reboots, copy drivers\ATK.VirtualLampArray\package-abi-v2\ in, test-sign, and run pnputil'
