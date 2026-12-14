#requires -RunAsAdministrator
<#
    Deploy the ABI v2 driver into ATKLampLab25H2 and run M2/M3.

    Two corrections from the review are applied here:
      1. Do NOT disable HVCI in the guest by default. Read the real
         SecurityServicesRunning first. Microsoft's rule is that under HVCI a
         test-signed driver must be signed by a trusted test certificate - not
         that HVCI has to be off. Turning it off is a last resort, and only
         against a specific, observed compatibility failure.
      2. pnputil /add-driver /install does NOT create a ROOT device node. The
         node has to exist before the driver can bind, so devcon install is used
         to create and install it in one step.

    Everything runs from the host over PowerShell Direct (the officially
    supported channel, no network dependency).
#>
$out = 'D:\lab\deploy-m2-m3.txt'
"=== $(Get-Date -Format o) ===" | Out-File $out -Encoding UTF8
function L($m) { Write-Host $m; $m | Out-File $out -Append -Encoding UTF8 }

$payload = 'E:\Documents\deepseek-harness\default-workspace\_atkbuild\vm-payload'
$pw = ConvertTo-SecureString 'Passw0rd!' -AsPlainText -Force
$cred = New-Object System.Management.Automation.PSCredential('User', $pw)

try {
    $s = New-PSSession -VMName ATKLampLab25H2 -Credential $cred -ErrorAction Stop
    L 'guest session ok'

    # --- state before touching anything ------------------------------------
    L '--- guest security state ---'
    Invoke-Command -Session $s -ScriptBlock {
        $dg = Get-CimInstance -Namespace root\Microsoft\Windows\DeviceGuard Win32_DeviceGuard
        "SecurityServicesRunning = $($dg.SecurityServicesRunning -join ',')"
        "SecurityServicesConfigured = $($dg.SecurityServicesConfigured -join ',')"
        "VirtualizationBasedSecurityStatus = $($dg.VirtualizationBasedSecurityStatus)"
        "testsigning = " + ((bcdedit /enum '{current}' | Select-String testsigning | Out-String).Trim())
    } | ForEach-Object { L $_ }

    # testsigning must be on; that is a documented, reversible dev setting.
    Invoke-Command -Session $s -ScriptBlock {
        bcdedit /set testsigning on 2>&1 | Out-String
    } | ForEach-Object { L $_ }

    # --- stage the payload --------------------------------------------------
    L 'copying payload into the guest'
    New-Item -ItemType Directory -Path 'C:\atk-lab' -Force | Out-Null
    Copy-Item -ToSession $s -Path "$payload\package-abi-v2" -Destination 'C:\atk-lab' -Recurse -Force
    Copy-Item -ToSession $s -Path "$payload\signtool.exe" -Destination 'C:\atk-lab' -Force
    Copy-Item -ToSession $s -Path "$payload\installer\devcon.exe" -Destination 'C:\atk-lab' -Force
    Copy-Item -ToSession $s -Path "$payload\atkbridge.exe" -Destination 'C:\atk-lab' -Force

    L 'creating a self-signed test cert and trusting it'
    $thumb = Invoke-Command -Session $s -ScriptBlock {
        $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=ATK ChromaBridge Lab' `
            -CertStoreLocation Cert:\LocalMachine\My
        $root = New-Object System.Security.Cryptography.X509Certificates.X509Store 'Root','LocalMachine'
        $root.Open('ReadWrite'); $root.Add($cert); $root.Close()
        $pub = New-Object System.Security.Cryptography.X509Certificates.X509Store 'TrustedPublisher','LocalMachine'
        $pub.Open('ReadWrite'); $pub.Add($cert); $pub.Close()
        $cert.Thumbprint
    }
    L "cert thumbprint: $thumb"

    L 'signing sys and cat'
    Invoke-Command -Session $s -ArgumentList $thumb -ScriptBlock {
        param($t)
        & 'C:\atk-lab\signtool.exe' sign /fd SHA256 /sha1 $t /sm 'C:\atk-lab\package-abi-v2\ATK.VirtualLampArray.sys' 2>&1 | Out-String
        & 'C:\atk-lab\signtool.exe' sign /fd SHA256 /sha1 $t /sm 'C:\atk-lab\package-abi-v2\atk.virtuallamparray.cat' 2>&1 | Out-String
    } | ForEach-Object { L $_ }

    # --- create the ROOT device node and install ----------------------------
    L 'creating ROOT device node with devcon install'
    Invoke-Command -Session $s -ScriptBlock {
        & 'C:\atk-lab\devcon.exe' install 'C:\atk-lab\package-abi-v2\ATK.VirtualLampArray.inf' 'ROOT\ATKChromaLampArray' 2>&1 | Out-String
        "devcon exit=$LASTEXITCODE"
    } | ForEach-Object { L $_ }

    L '--- M2: device node present? ---'
    Invoke-Command -Session $s -ScriptBlock {
        Get-PnpDevice -ErrorAction SilentlyContinue |
            Where-Object { $_.InstanceId -like 'ROOT\ATKChromaLampArray*' } |
            Select-Object Status,Class,FriendlyName,InstanceId | Format-Table -AutoSize | Out-String
    } | ForEach-Object { L $_ }

    L '--- M2: lamparray list ---'
    Invoke-Command -Session $s -ScriptBlock {
        & 'C:\atk-lab\atkbridge.exe' lamparray list 2>&1 | Out-String
    } | ForEach-Object { L $_ }

    Remove-PSSession $s
} catch {
    L "EXCEPTION: $($_.Exception.Message)"
}
L 'DONE'
