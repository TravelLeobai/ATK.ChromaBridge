#requires -RunAsAdministrator
<#
.SYNOPSIS
    Stage ABI v2 payload into ATKLampLab, test-sign inside the isolated VM,
    install ATK.VirtualLampArray, and run M2 + M3 verification.
#>
[CmdletBinding()]
param(
    [string]$VmName = 'ATKLampLab',
    [string]$GuestUser = 'User',
    [string]$GuestPassword = 'Passw0rd!',
    [string]$PayloadDir = 'E:\Documents\deepseek-harness\default-workspace\_atkbuild\vm-payload',
    [string]$LogPath = 'D:\lab\m2-m3.log'
)

$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $LogPath) | Out-Null
"=== M2/M3 run started $(Get-Date -Format o) ===" | Set-Content -Path $LogPath

function Say([string]$msg) {
    $line = "[{0:HH:mm:ss}] {1}" -f (Get-Date), $msg
    Write-Host $line
    Add-Content -Path $LogPath -Value $line
}

if (-not (Test-Path $PayloadDir)) {
    throw "Payload directory missing: $PayloadDir"
}

$sec = ConvertTo-SecureString $GuestPassword -AsPlainText -Force
$cred = New-Object System.Management.Automation.PSCredential($GuestUser, $sec)

Say "Connecting to $VmName via PowerShell Direct..."
$session = New-PSSession -VMName $VmName -Credential $cred -ErrorAction Stop
Say "Connected."

try {
    Say "Copying payload to C:\atk-lab inside $VmName..."
    Invoke-Command -Session $session -ScriptBlock {
        if (Test-Path 'C:\atk-lab') { Remove-Item 'C:\atk-lab' -Recurse -Force }
        New-Item -ItemType Directory -Force -Path 'C:\atk-lab' | Out-Null
    }
    Copy-Item -Path "$PayloadDir\*" -Destination 'C:\atk-lab\' -ToSession $session -Recurse -Force
    Say "Payload copied."

    $guestOut = Invoke-Command -Session $session -ScriptBlock {
        $ErrorActionPreference = 'Continue'
        $signtool = 'C:\atk-lab\signtool.exe'
        $pkgDir   = 'C:\atk-lab\package-abi-v2'
        $sysPath  = Join-Path $pkgDir 'ATK.VirtualLampArray.sys'
        $infPath  = Join-Path $pkgDir 'ATK.VirtualLampArray.inf'
        $catPath  = Join-Path $pkgDir 'atk.virtuallamparray.cat'
        $cli      = 'C:\atk-lab\atkbridge.exe'

        Write-Output '=== 1. Guest Security & Boot State ==='
        bcdedit /enum '{current}' | Select-String -Pattern 'testsigning|nointegritychecks'
        Get-CimInstance -Namespace root\Microsoft\Windows\DeviceGuard -ClassName Win32_DeviceGuard |
            Select-Object SecurityServicesRunning, CodeIntegrityPolicyEnforcementStatus

        Write-Output '=== 2. Isolated Test-Signing Certificate ==='
        $cert = Get-ChildItem Cert:\LocalMachine\My |
            Where-Object { $_.Subject -eq 'CN=ATK ChromaBridge Lab' } |
            Select-Object -First 1
        if (-not $cert) {
            $cert = New-SelfSignedCertificate -Type CodeSigningCert `
                -Subject 'CN=ATK ChromaBridge Lab' `
                -CertStoreLocation Cert:\LocalMachine\My
        }
        foreach ($storeName in @('Root', 'TrustedPublisher')) {
            $store = New-Object System.Security.Cryptography.X509Certificates.X509Store $storeName, 'LocalMachine'
            $store.Open('ReadWrite')
            if (-not ($store.Certificates | Where-Object { $_.Thumbprint -eq $cert.Thumbprint })) {
                $store.Add($cert)
            }
            $store.Close()
        }
        Write-Output ("Thumbprint=" + $cert.Thumbprint)

        & $signtool sign /sm /fd SHA256 /sha1 $cert.Thumbprint $sysPath
        Write-Output "SIGN_SYS=$LASTEXITCODE"
        & $signtool sign /sm /fd SHA256 /sha1 $cert.Thumbprint $catPath
        Write-Output "SIGN_CAT=$LASTEXITCODE"

        Write-Output '=== 3. Stage Driver & Create Root Device ==='
        & pnputil.exe /add-driver $infPath /install
        Write-Output "PNPUTIL=$LASTEXITCODE"

        $existing = Get-PnpDevice -ErrorAction SilentlyContinue |
            Where-Object { $_.InstanceId -like 'ROOT\*ATK*' }
        if (-not $existing) {
            if (Test-Path 'C:\Windows\System32\devgen.exe') {
                & 'C:\Windows\System32\devgen.exe' /add /bus ROOT /hardwareid 'ROOT\ATKChromaLampArray'
                Write-Output "DEVGEN=$LASTEXITCODE"
            } else {
                Write-Output 'ERR: devgen.exe not found in System32'
            }
        } else {
            Write-Output ("Existing root device: " + ($existing.InstanceId -join ', '))
        }

        Start-Sleep -Seconds 3

        Write-Output '=== 4. M2: PnP & LampArray Enumeration ==='
        Get-PnpDevice -ErrorAction SilentlyContinue |
            Where-Object { $_.InstanceId -like '*ATK*' -or $_.FriendlyName -like '*ATK*' -or $_.FriendlyName -like '*Lamp*' } |
            Format-Table Status, Class, FriendlyName, InstanceId -AutoSize | Out-String

        & $cli lamparray list
        Write-Output "LAMPARRAY_LIST=$LASTEXITCODE"
        & $cli lamparray inspect 0
        Write-Output "LAMPARRAY_INSPECT=$LASTEXITCODE"
        & $cli lamparray status
        Write-Output "LAMPARRAY_STATUS=$LASTEXITCODE"

        Write-Output '=== 5. M3: Standard LampArray -> Driver -> Rust -> Mock HID ==='
        & $cli lamparray test-pattern
        Write-Output "LAMPARRAY_PATTERN=$LASTEXITCODE"
        & $cli lamparray verify-roundtrip
        Write-Output "LAMPARRAY_ROUNDTRIP=$LASTEXITCODE"
    }

    $guestOut | ForEach-Object {
        $line = $_.ToString()
        Write-Host $line
        Add-Content -Path $LogPath -Value $line
    }
} finally {
    Remove-PSSession $session -ErrorAction SilentlyContinue
}
Say "Done. Full log saved to $LogPath"
