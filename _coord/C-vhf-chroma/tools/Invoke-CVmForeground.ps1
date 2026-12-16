#requires -RunAsAdministrator
<#
    C-line FOREGROUND probe — NO REBOOT, NO autologon, does not touch the loaded driver.
    Per user 2026-12-16: use VMConnect to the CURRENT interactive desktop, run a
    normal-privilege foreground WinRT probe, open Windows Dynamic Lighting settings,
    compare against the PS Direct network-logon baseline.

    Method: stage the probe into the guest via PS Direct (network logon, file copy only),
    then register a scheduled task with -LogonType Interactive -RunLevel Limited and
    Start-ScheduledTask immediately. If a console session is logged on, the task runs
    in THAT interactive session as the normal user — no reboot needed. Also opens
    ms-settings:lighting (the system's own LampArray enumeration UI) in that session.
    Launches VMConnect on the host so the desktop + settings page are visible.

    Guest-only. Does NOT touch host security / Razer / Devices.xml / WriteGate.
    Log: D:\lab\C-vm-foreground.txt
#>
$ErrorActionPreference = 'Continue'
$log = 'D:\lab\C-vm-foreground.txt'
function L($m) { Write-Host $m; Add-Content -Path $log -Value $m -Encoding UTF8 }
"=== C-line foreground probe (no reboot) $(Get-Date -Format o) ===" | Set-Content $log -Encoding UTF8
$tools = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\C-vhf-chroma\tools'
$coord = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\C-vhf-chroma'

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin) { L 'FATAL: not elevated'; exit 1 }
$vm = Get-VM -Name ATKLampLab25H2 -ErrorAction SilentlyContinue
if ($null -eq $vm) { L 'FATAL: VM not found'; exit 1 }
L ("VM State: {0} | Heartbeat: {1}" -f $vm.State, $vm.Heartbeat)
if ($vm.State -ne 'Running') { L 'FATAL: VM not Running; user said no reboot/start — stopping. Start it manually if needed.'; exit 1 }

$pw = ConvertTo-SecureString 'Passw0rd!' -AsPlainText -Force
$cred = New-Object System.Management.Automation.PSCredential('User', $pw)
$s = $null
$deadline = (Get-Date).AddMinutes(4)
while ($null -eq $s -and (Get-Date) -lt $deadline) {
    try { $s = New-PSSession -VMName ATKLampLab25H2 -Credential $cred -ErrorAction Stop }
    catch { L ("session not ready: " + $_.Exception.Message); Start-Sleep -Seconds 10 }
}
if ($null -eq $s) { L 'FATAL: no guest session'; exit 1 }
L 'guest session ok (network logon, used for staging only)'

# stage probe + helper + a foreground wrapper
Invoke-Command -Session $s -ScriptBlock { New-Item -ItemType Directory 'C:\atk-lab' -Force | Out-Null }
Copy-Item -ToSession $s -Path "$tools\guest\winrt-probe2.ps1" -Destination 'C:\atk-lab\winrt-probe2.ps1' -Force
Copy-Item -ToSession $s -Path "$tools\guest\AtkNative.ps1" -Destination 'C:\atk-lab\AtkNative.ps1' -Force
# Rust contrast probes V1 (main-thread) / V2 (--mta), built host-side (commit 359bc00)
$probeExe = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\native\target\release\lamp-probe.exe'
if (Test-Path $probeExe) { Copy-Item -ToSession $s -Path $probeExe -Destination 'C:\atk-lab\lamp-probe.exe' -Force; L 'staged lamp-probe.exe (V1/V2)' } else { L 'WARN: lamp-probe.exe not built; V1/V2 Rust contrast skipped' }

# baseline: session + service state in the NETWORK logon
L '--- baseline (PS Direct network logon) ---'
Invoke-Command -Session $s -ScriptBlock {
    "probe SessionId=" + (Get-Process -Id $PID).SessionId
    (query session 2>&1 | Out-String)
    Get-CimInstance Win32_Service | Where-Object { $_.Name -match 'DevicesFlowUserSvc|DeviceAssociation|LampArray|Lighting' } | Select-Object Name, State, StartMode | Format-Table -AutoSize | Out-String
} | ForEach-Object { L $_ }

# Is there a logged-on interactive console session? (Interactive task needs one.)
$console = Invoke-Command -Session $s -ScriptBlock {
    $q = (query session 2>&1 | Out-String)
    # console session Active => interactive logon present
    if ($q -match 'console\s+\S*\s*Active') { 'Active' }
    elseif ($q -match 'console') { 'PresentNotActive' }
    else { 'None' }
}
L ("console session state: {0}" -f $console)

# foreground wrapper: open Dynamic Lighting settings, then run the WinRT probe (normal priv)
$wrapper = @'
$wlog = 'C:\atk-lab\foreground-wrap.log'
function W($m){ Add-Content -Path $wlog -Value ('{0} {1}' -f (Get-Date -Format 'HH:mm:ss.fff'), $m) -Encoding UTF8 }
"=== foreground wrapper $(Get-Date -Format o) pid=$PID session=$((Get-Process -Id $PID).SessionId) ===" | Set-Content $wlog -Encoding UTF8
W 'opening ms-settings:personalization-lighting (Windows Dynamic Lighting settings)'
try { Start-Process 'explorer.exe' 'ms-settings:personalization-lighting'; W 'settings launch issued' } catch { W ("settings launch err: " + $_.Exception.Message) }
Start-Sleep -Seconds 3
W 'running winrt-probe2.ps1 (PS reference) in this interactive session'
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File 'C:\atk-lab\winrt-probe2.ps1' *>> $wlog
W 'PS probe returned'
# C-line contrast: V1 (main-thread) then V2 (--mta), same session/driver, sequential.
if (Test-Path 'C:\atk-lab\lamp-probe.exe') {
    W 'V1 Rust probe (main thread) start'
    & 'C:\atk-lab\lamp-probe.exe' --timeout 45 *> 'C:\atk-lab\v1.log'
    W ("V1 exit={0}" -f $LASTEXITCODE)
    W 'V2 Rust probe (--mta) start'
    & 'C:\atk-lab\lamp-probe.exe' --mta --timeout 45 *> 'C:\atk-lab\v2.log'
    W ("V2 exit={0}" -f $LASTEXITCODE)
} else { W 'lamp-probe.exe absent; V1/V2 skipped' }
# V3 (MS official LampArray sample) placeholder: build/deploy pending; record absence.
W 'V3 MS official sample: NOT YET DEPLOYED (build pending UAC-free prep)'
W 'wrapper done'
'@
$wrapperBytes = [System.Text.Encoding]::UTF8.GetBytes($wrapper)
Invoke-Command -Session $s -ScriptBlock { param($b) [System.IO.File]::WriteAllBytes('C:\atk-lab\foreground-wrap.ps1', $b) } -ArgumentList (,$wrapperBytes)

# register Interactive + Limited (normal privilege) task and start it NOW (no reboot)
L '--- registering + starting interactive foreground task (no reboot) ---'
Invoke-Command -Session $s -ScriptBlock {
    Remove-Item 'C:\atk-lab\winrt-probe2.log','C:\atk-lab\foreground-wrap.log' -Force -ErrorAction SilentlyContinue
    $act = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument '-NoProfile -ExecutionPolicy Bypass -WindowStyle Normal -File C:\atk-lab\foreground-wrap.ps1'
    $prin = New-ScheduledTaskPrincipal -UserId 'User' -LogonType Interactive -RunLevel Limited
    $set = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Minutes 4)
    Register-ScheduledTask -TaskName 'AtkForegroundProbe' -Action $act -Principal $prin -Settings $set -Force | Out-Null
    Start-ScheduledTask -TaskName 'AtkForegroundProbe'
    Start-Sleep -Seconds 2
    (Get-ScheduledTask -TaskName 'AtkForegroundProbe').State
    (Get-ScheduledTaskInfo -TaskName 'AtkForegroundProbe' | Select-Object LastRunTime, LastTaskResult, NumberOfMissedRuns | Out-String)
} | ForEach-Object { L $_ }

# launch VMConnect on the host so the user can see the desktop + settings page
L '--- launching VMConnect (host) for visual confirmation ---'
try { Start-Process 'vmconnect.exe' -ArgumentList 'localhost','ATKLampLab25H2' -ErrorAction Stop; L 'vmconnect launched' } catch { L ("vmconnect err: " + $_.Exception.Message) }

# wait for the probe log (interactive task runs only if a console session is logged on)
$deadline = (Get-Date).AddMinutes(3)
$haveLog = $false
while ((Get-Date) -lt $deadline) {
    $haveLog = Invoke-Command -Session $s -ScriptBlock { Test-Path 'C:\atk-lab\winrt-probe2.log' }
    if ($haveLog) { break }
    Start-Sleep -Seconds 8
}
L ("probe log present: {0}" -f $haveLog)
if (-not $haveLog) {
    L 'NOTE: no probe log — the interactive task likely did not run because no console session is logged on (lock screen?). Unlock the VM via VMConnect, then re-run this script. NO reboot performed.'
    Invoke-Command -Session $s -ScriptBlock { (Get-ScheduledTaskInfo -TaskName 'AtkForegroundProbe' | Out-String); (query session 2>&1 | Out-String) } | ForEach-Object { L $_ }
}

L '--- interactive-session state + probe log ---'
Invoke-Command -Session $s -ScriptBlock {
    "probe SessionId=" + (Get-Process -Id $PID).SessionId
    (query session 2>&1 | Out-String)
    Get-CimInstance Win32_Service | Where-Object { $_.Name -match 'DevicesFlowUserSvc|DeviceAssociation|LampArray|Lighting' } | Select-Object Name, State, StartMode | Format-Table -AutoSize | Out-String
    if (Test-Path 'C:\atk-lab\foreground-wrap.log') { '--- foreground-wrap.log ---'; Get-Content 'C:\atk-lab\foreground-wrap.log' }
    if (Test-Path 'C:\atk-lab\v1.log') { '--- V1 Rust main-thread ---'; Get-Content 'C:\atk-lab\v1.log' } else { 'NO V1 LOG' }
    if (Test-Path 'C:\atk-lab\v2.log') { '--- V2 Rust MTA ---'; Get-Content 'C:\atk-lab\v2.log' } else { 'NO V2 LOG' }
    if (Test-Path 'C:\atk-lab\winrt-probe2.log') { '--- winrt-probe2.log ---'; Get-Content 'C:\atk-lab\winrt-probe2.log' } else { 'NO PROBE LOG' }
    . 'C:\atk-lab\AtkNative.ps1'
    $ctrl = @(Get-AtkControlPaths)
    if ($ctrl.Count -gt 0) { 'DIAG after foreground probe: ' + [AtkNative]::Diag($ctrl[0]) }
} | ForEach-Object { L $_ }

Copy-Item -FromSession $s -Path 'C:\atk-lab\winrt-probe2.log' -Destination 'D:\lab\C-guest-winrt-foreground.log' -Force -ErrorAction SilentlyContinue
Copy-Item -FromSession $s -Path 'C:\atk-lab\foreground-wrap.log' -Destination 'D:\lab\C-foreground-wrap.log' -Force -ErrorAction SilentlyContinue
Copy-Item -FromSession $s -Path 'C:\atk-lab\v1.log' -Destination 'D:\lab\C-v1-mainthread.log' -Force -ErrorAction SilentlyContinue
Copy-Item -FromSession $s -Path 'C:\atk-lab\v2.log' -Destination 'D:\lab\C-v2-mta.log' -Force -ErrorAction SilentlyContinue
Remove-PSSession $s
Copy-Item $log "$coord\03-vm-foreground.txt" -Force
Copy-Item 'D:\lab\C-guest-winrt-foreground.log' "$coord\03-guest-winrt-foreground.log" -Force -ErrorAction SilentlyContinue
L 'DONE'