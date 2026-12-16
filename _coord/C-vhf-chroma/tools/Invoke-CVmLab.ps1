#requires -RunAsAdministrator
<#
    C-line VM lab run: one elevated script, one UAC consent.
    Target VM: ATKLampLab25H2 (guest-only test signing; host security untouched).
    Phases: state -> conditional redeploy -> IOCTL/HID positive control ->
            watchdog-guarded WinRT FromIdAsync probe -> post-probe diagnostics ->
            Dynamic Lighting declarative checks -> copy evidence back.
    Log: D:\lab\C-vm-run.txt (copied to _coord\C-vhf-chroma\03-vm-run.txt at the end).
#>
$ErrorActionPreference = 'Continue'
$log = 'D:\lab\C-vm-run.txt'
function L($m) { Write-Host $m; Add-Content -Path $log -Value $m -Encoding UTF8 }
"=== C-line VM run $(Get-Date -Format o) ===" | Set-Content $log -Encoding UTF8

$tools = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\C-vhf-chroma\tools'
$payload = 'E:\Documents\deepseek-harness\default-workspace\_atkbuild\vm-payload'
$pkg = 'D:\lab\pkg-vhf4'
$coord = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\C-vhf-chroma'

# --- 0. elevation + VM state -------------------------------------------------
$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
L "host elevated=$isAdmin user=$env:USERNAME"
if (-not $isAdmin) { L 'FATAL: not elevated'; exit 1 }

$vm = Get-VM -Name ATKLampLab25H2 -ErrorAction SilentlyContinue
if ($null -eq $vm) { L 'FATAL: VM ATKLampLab25H2 not found'; Get-VM | ForEach-Object { L ("  vm: " + $_.Name + " " + $_.State) }; exit 1 }
L ("VM state=" + $vm.State)
if ($vm.State -ne 'Running') {
    L 'starting VM...'
    Start-VM -Name ATKLampLab25H2
}

$pw = ConvertTo-SecureString 'Passw0rd!' -AsPlainText -Force
$cred = New-Object System.Management.Automation.PSCredential('User', $pw)
$s = $null
$deadline = (Get-Date).AddMinutes(8)
while ($null -eq $s -and (Get-Date) -lt $deadline) {
    try { $s = New-PSSession -VMName ATKLampLab25H2 -Credential $cred -ErrorAction Stop }
    catch { L ("guest session not ready: " + $_.Exception.Message); Start-Sleep -Seconds 15 }
}
if ($null -eq $s) { L 'FATAL: no guest session after 8 minutes'; exit 1 }
L 'guest session ok'

# --- 1. stage probe files ----------------------------------------------------
Invoke-Command -Session $s -ScriptBlock { New-Item -ItemType Directory -Path 'C:\atk-lab' -Force | Out-Null }
Copy-Item -ToSession $s -Path "$tools\guest\AtkNative.ps1" -Destination 'C:\atk-lab\AtkNative.ps1' -Force
Copy-Item -ToSession $s -Path "$tools\guest\winrt-probe2.ps1" -Destination 'C:\atk-lab\winrt-probe2.ps1' -Force
L 'probe files staged'

# --- 2. guest state ----------------------------------------------------------
L '--- guest state ---'
Invoke-Command -Session $s -ScriptBlock {
    "guest time: $(Get-Date -Format o)"
    "OS: " + (Get-CimInstance Win32_OperatingSystem).Caption + " build " + (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion').CurrentBuildNumber + "." + (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion').UBR
    $dg = Get-CimInstance -Namespace root\Microsoft\Windows\DeviceGuard Win32_DeviceGuard -ErrorAction SilentlyContinue
    if ($dg) { "SecurityServicesRunning = $($dg.SecurityServicesRunning -join ',')  VBSStatus = $($dg.VirtualizationBasedSecurityStatus)" }
    "testsigning: " + ((bcdedit /enum '{current}' | Select-String 'testsigning' | Out-String).Trim())
    "--- PnP ROOT\ATK / VHF ---"
    Get-PnpDevice -ErrorAction SilentlyContinue | Where-Object { $_.InstanceId -match 'ROOT\\ATK|VHF' } |
        Format-Table Status, Class, FriendlyName, InstanceId -AutoSize | Out-String -Width 220
    "--- driver store (ATK) ---"
    pnputil /enum-drivers | Select-String -Pattern 'ATK|virtuallamp' -Context 3, 7 | Out-String -Width 200
    "--- C:\atk-lab ---"
    Get-ChildItem 'C:\atk-lab' -ErrorAction SilentlyContinue | Select-Object Name, Length, LastWriteTime | Format-Table -AutoSize | Out-String
} | ForEach-Object { L $_ }

# --- 3. conditional redeploy --------------------------------------------------
$devOk = Invoke-Command -Session $s -ScriptBlock {
    # 2026-12-16: guest instance id is ROOT\ATKCHROMABRIDGE\0000 (HWID ROOT\ATKChromaLampArray),
    # so match by class+status instead of by InstanceId prefix (the old check was always 0 ->
    # needless redeploy -> duplicate \0001 node -> control interface enumeration returned 0).
    $ok = @(Get-PnpDevice -Class 'ATKChromaBridge' -ErrorAction SilentlyContinue | Where-Object { $_.Status -eq 'OK' })
    $ok | ForEach-Object { "  ok-device: $($_.InstanceId)" }
    $ok.Count
}
L "device OK count=$devOk"
if ($devOk -eq 0) {
    L '--- redeploying pkg-vhf4 ---'
    Copy-Item -ToSession $s -Path $pkg -Destination 'C:\atk-lab' -Recurse -Force
    Copy-Item -ToSession $s -Path "$payload\signtool.exe" -Destination 'C:\atk-lab\signtool.exe' -Force
    Copy-Item -ToSession $s -Path "$payload\installer\devcon.exe" -Destination 'C:\atk-lab\devcon.exe' -Force
    Invoke-Command -Session $s -ScriptBlock {
        $cert = Get-ChildItem Cert:\LocalMachine\My | Where-Object { $_.Subject -eq 'CN=ATK ChromaBridge Lab' } | Select-Object -First 1
        if ($null -eq $cert) {
            $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=ATK ChromaBridge Lab' -CertStoreLocation Cert:\LocalMachine\My
            foreach ($storeName in 'Root', 'TrustedPublisher') {
                $st = New-Object System.Security.Cryptography.X509Certificates.X509Store $storeName, 'LocalMachine'
                $st.Open('ReadWrite'); $st.Add($cert); $st.Close()
            }
        }
        "cert: $($cert.Thumbprint)"
        & 'C:\atk-lab\signtool.exe' sign /fd SHA256 /sha1 $cert.Thumbprint /sm 'C:\atk-lab\pkg-vhf4\ATK.VirtualLampArray.sys' 2>&1 | Out-String
        & 'C:\atk-lab\signtool.exe' sign /fd SHA256 /sha1 $cert.Thumbprint /sm 'C:\atk-lab\pkg-vhf4\atk.virtuallamparray.cat' 2>&1 | Out-String
        & 'C:\atk-lab\devcon.exe' install 'C:\atk-lab\pkg-vhf4\ATK.VirtualLampArray.inf' 'ROOT\ATKChromaLampArray' 2>&1 | Out-String
        "devcon exit=$LASTEXITCODE"
        Start-Sleep -Seconds 3
        Get-PnpDevice | Where-Object { $_.InstanceId -match 'ROOT\\ATK|VHF' } | Format-Table Status, Class, FriendlyName, InstanceId -AutoSize | Out-String -Width 220
    } | ForEach-Object { L $_ }
}

# --- 4. IOCTL baseline + HID positive control ---------------------------------
L '--- IOCTL / HID positive control ---'
Invoke-Command -Session $s -ScriptBlock {
    Invoke-Expression (Get-Content 'C:\atk-lab\AtkNative.ps1' -Raw)  # exec-policy proof (Restricted sessions block dot-source)
    $ctrl = @(Get-AtkControlPaths)
    "control interface paths: $($ctrl.Count)  [diag: $([AtkNative]::EnumDiag)]"
    $ctrl | ForEach-Object { "  $_" }
    if ($ctrl.Count -eq 0) {
        'fallback: PnP DEVPKEY_Device_Interface for class ATKChromaBridge'
        Get-PnpDevice -Class 'ATKChromaBridge' -ErrorAction SilentlyContinue | ForEach-Object {
            "  pnp: $($_.InstanceId) status=$($_.Status)"
            try { $p = Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName 'DEVPKEY_Device_Interface' -ErrorAction Stop; "    iface: $($p.Data)" }
            catch { "    iface prop err: $($_.Exception.Message)" }
        }
    }
    $hid = @(Get-AtkVhfHidPaths)
    "VHF HID paths: $($hid.Count)  [diag: $([AtkNative]::EnumDiag)]"
    $hid | ForEach-Object { "  $_" }
    if ($hid.Count -eq 0) {
        'fallback: HIDClass devices matching HID_DEVICE_SYSTEM_VHF'
        Get-PnpDevice -Class 'HIDClass' -ErrorAction SilentlyContinue | Where-Object { $_.InstanceId -match 'HID_DEVICE_SYSTEM_VHF' } | ForEach-Object { "  $($_.InstanceId) status=$($_.Status)" }
    }
    if ($ctrl.Count -eq 0) { 'NO CONTROL INTERFACE - aborting IOCTL phase'; return }
    $c = $ctrl[0]
    "GET_INFO(0x226000):       " + [AtkNative]::Ioctl($c, 0x226000, 64)
    "GET_STATE(0x226008):      " + [AtkNative]::Ioctl($c, 0x226008, 256)
    "GET_DESCRIPTOR(0x226014): " + [AtkNative]::Ioctl($c, 0x226014, 2048)
    "DIAG baseline:            " + [AtkNative]::Diag($c)
    $col01 = @($hid | Where-Object { $_ -match 'Col01' })
    if ($col01.Count -eq 0) { 'NO Col01 HID path - aborting HID phase'; return }
    $h = $col01[0]
    "HID target: $h"
    "step1 " + [AtkNative]::HidGetFeatureFull($h, 1, 51)
    "DIAG after step1:         " + [AtkNative]::Diag($c)
    "step2 " + [AtkNative]::HidGetFeature($h, 1, 51)
    "DIAG after step2:         " + [AtkNative]::Diag($c)
    "step3 " + [AtkNative]::HidSetFeature($h, [byte[]](2, 0, 0))
    "DIAG after step3:         " + [AtkNative]::Diag($c)
    "step4 " + [AtkNative]::HidGetFeatureFull($h, 3, 51)
    "DIAG after step4:         " + [AtkNative]::Diag($c)
    "step5 " + [AtkNative]::HidSetFeature($h, [byte[]](2, 5, 0))
    "step6 " + [AtkNative]::HidGetFeatureFull($h, 3, 51)
    "DIAG after step6:         " + [AtkNative]::Diag($c)
    "step7 " + [AtkNative]::HidSetFeature($h, [byte[]](2, 62, 0))
    "step8 " + [AtkNative]::HidGetFeatureFull($h, 3, 51)
    "DIAG after step8:         " + [AtkNative]::Diag($c)
} | ForEach-Object { L $_ }

# --- 5. WinRT probe with watchdog ---------------------------------------------
L '--- WinRT FromIdAsync probe (watchdog 90s) ---'
$proc = Invoke-Command -Session $s -ScriptBlock {
    Start-Process powershell.exe -ArgumentList '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', 'C:\atk-lab\winrt-probe2.ps1' -PassThru -WindowStyle Hidden
}
$guestPid = $proc.Id
L "guest probe pid=$guestPid"
$alive = $true
$deadline = (Get-Date).AddSeconds(90)
while ((Get-Date) -lt $deadline) {
    Start-Sleep -Seconds 5
    $alive = Invoke-Command -Session $s -ScriptBlock { param($p) [bool](Get-Process -Id $p -ErrorAction SilentlyContinue) } -ArgumentList $guestPid
    if (-not $alive) { break }
}
if ($alive) {
    L 'WATCHDOG: probe still running after 90s - killing'
    Invoke-Command -Session $s -ScriptBlock { param($p) Stop-Process -Id $p -Force -ErrorAction SilentlyContinue; "killed $p" } -ArgumentList $guestPid | ForEach-Object { L $_ }
} else {
    L 'probe process exited on its own'
}
L '--- guest probe log ---'
Invoke-Command -Session $s -ScriptBlock {
    if (Test-Path 'C:\atk-lab\winrt-probe2.log') { Get-Content 'C:\atk-lab\winrt-probe2.log' } else { 'NO PROBE LOG' }
} | ForEach-Object { L $_ }

# --- 6. post-probe diagnostics -------------------------------------------------
L '--- post-probe DIAG + Lighting registry ---'
Invoke-Command -Session $s -ScriptBlock {
    Invoke-Expression (Get-Content 'C:\atk-lab\AtkNative.ps1' -Raw)  # exec-policy proof (Restricted sessions block dot-source)
    $ctrl = @(Get-AtkControlPaths)
    if ($ctrl.Count -gt 0) { "DIAG after WinRT probe: " + [AtkNative]::Diag($ctrl[0]) } else { 'no control interface' }
    foreach ($rk in 'HKCU:\SOFTWARE\Microsoft\Lighting', 'HKLM:\SOFTWARE\Microsoft\Lighting') {
        if (Test-Path $rk) {
            "KEY $rk"
            Get-ItemProperty $rk -ErrorAction SilentlyContinue | Format-List * | Out-String -Width 200
            Get-ChildItem $rk -Recurse -ErrorAction SilentlyContinue | ForEach-Object {
                "  SUB " + $_.PSChildName
                Get-ItemProperty $_.PSPath -ErrorAction SilentlyContinue | Format-List * | Out-String -Width 200
            }
        } else { "absent: $rk" }
    }
} | ForEach-Object { L $_ }

# --- 7. Dynamic Lighting declarative checks (guest) ----------------------------
L '--- guest Dynamic Lighting surface ---'
Invoke-Command -Session $s -ScriptBlock {
    $dll = "$env:SystemRoot\System32\Windows.Devices.Lights.dll"
    "Windows.Devices.Lights.dll: " + (Test-Path $dll)
    if (Test-Path $dll) { "  FileVersion=" + (Get-Item $dll).VersionInfo.FileVersion }
    "LampArray.dll: " + (Test-Path "$env:SystemRoot\System32\LampArray.dll")
    "SystemSettings.exe: " + (Test-Path "$env:SystemRoot\ImmersiveControlPanel\SystemSettings.exe")
    "services matching light/lamp/DevicesFlow/DeviceAssociation:"
    Get-Service | Where-Object { $_.Name -match 'light|lamp|DevicesFlow|DeviceAssociation' -or $_.DisplayName -match 'light|lamp|Devices Flow|Device Association' } | Format-Table Status, Name, DisplayName, StartType -AutoSize | Out-String -Width 200
    "per-user DevicesFlow / broker instances (CIM):"
    Get-CimInstance Win32_Service | Where-Object { $_.Name -match 'DevicesFlowUserSvc|DeviceAssociationBrokerSvc' } | Select-Object Name, State, StartMode | Format-Table -AutoSize | Out-String
    "interactive sessions (query session):"
    (query session 2>&1 | Out-String)
    "current session id: " + (Get-Process -Id $PID).SessionId
    "ActivatableClassId Windows.Devices.Lights.LampArray:"
    $ak = 'HKLM:\SOFTWARE\Microsoft\WindowsRuntime\ActivatableClassId\Windows.Devices.Lights.LampArray'
    if (Test-Path $ak) { Get-ItemProperty $ak | Format-List DllPath, ActivationType, Threading | Out-String -Width 200 } else { 'absent' }
    "HKCU Lighting (this logon session hive):"
    if (Test-Path 'HKCU:\SOFTWARE\Microsoft\Lighting') { Get-ChildItem 'HKCU:\SOFTWARE\Microsoft\Lighting' -Recurse -ErrorAction SilentlyContinue | Select-Object -ExpandProperty PSChildName } else { 'absent' }
    "CBS settings package:"
    Get-AppxPackage -AllUsers -Name '*Client.CBS*' -ErrorAction SilentlyContinue | Select-Object Name, Version, Status | Format-Table -AutoSize | Out-String
    "NOTE: interactive Settings UI verification not performed (PS Direct is a non-interactive logon; per-user DevicesFlowUserSvc may not be running)."
} | ForEach-Object { L $_ }

# --- 8. copy evidence back ------------------------------------------------------
Copy-Item -FromSession $s -Path 'C:\atk-lab\winrt-probe2.log' -Destination 'D:\lab\C-guest-winrt-probe2.log' -Force -ErrorAction SilentlyContinue
Remove-PSSession $s
Copy-Item $log "$coord\03-vm-run.txt" -Force
Copy-Item 'D:\lab\C-guest-winrt-probe2.log' "$coord\03-guest-winrt-probe2.log" -Force -ErrorAction SilentlyContinue
L 'DONE'