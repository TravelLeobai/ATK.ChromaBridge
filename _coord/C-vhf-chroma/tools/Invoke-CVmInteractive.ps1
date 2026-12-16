#requires -RunAsAdministrator
<#
    C-line CONTINGENCY: run the WinRT FromIdAsync probe in an INTERACTIVE guest
    session, to test the hypothesis that the per-user DevicesFlow / ambient-lighting
    server (which FromIdAsync talks to via SIPC/ALPC) only exists in an interactive
    logon, not in the PS Direct network logon.

    Guest-only. Sets autologon for the lab account, reboots the VM, registers a
    scheduled task that runs the probe at interactive logon, waits, collects the log.
    Does NOT touch host security. Run only after Invoke-CVmLab.ps1 confirms the
    service/session hypothesis (or as a directed follow-up).

    Log: D:\lab\C-vm-interactive.txt
#>
$ErrorActionPreference = 'Continue'
$log = 'D:\lab\C-vm-interactive.txt'
function L($m) { Write-Host $m; Add-Content -Path $log -Value $m -Encoding UTF8 }
"=== C-line interactive probe $(Get-Date -Format o) ===" | Set-Content $log -Encoding UTF8
$tools = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\C-vhf-chroma\tools'
$coord = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\C-vhf-chroma'

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin) { L 'FATAL: not elevated'; exit 1 }
$vm = Get-VM -Name ATKLampLab25H2 -ErrorAction SilentlyContinue
if ($null -eq $vm) { L 'FATAL: VM not found'; exit 1 }
if ($vm.State -ne 'Running') { Start-VM -Name ATKLampLab25H2 }

$pw = ConvertTo-SecureString 'Passw0rd!' -AsPlainText -Force
$cred = New-Object System.Management.Automation.PSCredential('User', $pw)
$s = $null
$deadline = (Get-Date).AddMinutes(8)
while ($null -eq $s -and (Get-Date) -lt $deadline) {
    try { $s = New-PSSession -VMName ATKLampLab25H2 -Credential $cred -ErrorAction Stop }
    catch { L ("session not ready: " + $_.Exception.Message); Start-Sleep -Seconds 15 }
}
if ($null -eq $s) { L 'FATAL: no guest session'; exit 1 }
L 'guest session ok'

# stage probe + helper
Invoke-Command -Session $s -ScriptBlock { New-Item -ItemType Directory 'C:\atk-lab' -Force | Out-Null }
Copy-Item -ToSession $s -Path "$tools\guest\winrt-probe2.ps1" -Destination 'C:\atk-lab\winrt-probe2.ps1' -Force
Copy-Item -ToSession $s -Path "$tools\guest\AtkNative.ps1" -Destination 'C:\atk-lab\AtkNative.ps1' -Force

# baseline service/session state (network logon)
L '--- baseline (PS Direct network logon) ---'
Invoke-Command -Session $s -ScriptBlock {
    "probe SessionId=" + (Get-Process -Id $PID).SessionId
    Get-CimInstance Win32_Service | Where-Object { $_.Name -match 'DevicesFlowUserSvc|DeviceAssociation' } | Select-Object Name, State, StartMode | Format-Table -AutoSize | Out-String
    (query session 2>&1 | Out-String)
} | ForEach-Object { L $_ }

# set autologon + register logon scheduled task, then reboot
L '--- configuring autologon + logon task ---'
Invoke-Command -Session $s -ScriptBlock {
    $wl = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'
    Set-ItemProperty $wl -Name AutoAdminLogon -Value '1'
    Set-ItemProperty $wl -Name DefaultUserName -Value 'User'
    Set-ItemProperty $wl -Name DefaultPassword -Value 'Passw0rd!'
    Set-ItemProperty $wl -Name DefaultDomainName -Value '.'
    # remove any stale probe log
    Remove-Item 'C:\atk-lab\winrt-probe2.log' -Force -ErrorAction SilentlyContinue
    $act = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument '-NoProfile -ExecutionPolicy Bypass -File C:\atk-lab\winrt-probe2.ps1'
    $trg = New-ScheduledTaskTrigger -AtLogOn -User 'User'
    $prin = New-ScheduledTaskPrincipal -UserId 'User' -LogonType Interactive -RunLevel Highest
    $set = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Minutes 5)
    Register-ScheduledTask -TaskName 'AtkWinrtProbe' -Action $act -Trigger $trg -Principal $prin -Settings $set -Force | Out-Null
    'autologon + AtkWinrtProbe task registered'
} | ForEach-Object { L $_ }
$preBoot = Invoke-Command -Session $s -ScriptBlock { (Get-CimInstance Win32_OperatingSystem).LastBootUpTime }
L ("guest pre-reboot boot time: {0}" -f $preBoot)
Remove-PSSession $s

L '--- rebooting VM for interactive logon ---'
Restart-VM -Name ATKLampLab25H2 -Force
Start-Sleep -Seconds 20

# wait for guest to come back AND confirm it actually rebooted (boot time changed);
# 2026-12-16: the last run went from reboot to done in 29s - it never really rebooted.
$s = $null
$deadline = (Get-Date).AddMinutes(8)
while ((Get-Date) -lt $deadline) {
    try {
        $cand = New-PSSession -VMName ATKLampLab25H2 -Credential $cred -ErrorAction Stop
        $bt = Invoke-Command -Session $cand -ScriptBlock { (Get-CimInstance Win32_OperatingSystem).LastBootUpTime }
        if ($bt -ne $preBoot) { $s = $cand; L ("guest rebooted; last boot={0}" -f $bt); break }
        L ("still old boot ({0}) - waiting for the reboot" -f $bt); Remove-PSSession $cand; Start-Sleep -Seconds 10
    } catch { Start-Sleep -Seconds 10 }
}
if ($null -eq $s) { L 'FATAL: guest did not return after reboot (boot time unchanged)'; exit 1 }
L 'guest back after reboot'

# wait for probe log to appear (interactive task runs at logon)
$deadline = (Get-Date).AddMinutes(4)
$haveLog = $false
while ((Get-Date) -lt $deadline) {
    $haveLog = Invoke-Command -Session $s -ScriptBlock { Test-Path 'C:\atk-lab\winrt-probe2.log' }
    if ($haveLog) { break }
    Start-Sleep -Seconds 10
}
L ("probe log present: {0}" -f $haveLog)

L '--- interactive-session state + probe log ---'
Invoke-Command -Session $s -ScriptBlock {
    "probe SessionId=" + (Get-Process -Id $PID).SessionId
    Get-CimInstance Win32_Service | Where-Object { $_.Name -match 'DevicesFlowUserSvc|DeviceAssociation' } | Select-Object Name, State, StartMode | Format-Table -AutoSize | Out-String
    (query session 2>&1 | Out-String)
    if (Test-Path 'C:\atk-lab\winrt-probe2.log') { Get-Content 'C:\atk-lab\winrt-probe2.log' } else { 'NO PROBE LOG' }
    Invoke-Expression (Get-Content 'C:\atk-lab\AtkNative.ps1' -Raw)  # exec-policy proof (Restricted sessions block dot-source)
    $ctrl = @(Get-AtkControlPaths)
    if ($ctrl.Count -gt 0) { 'DIAG after interactive probe: ' + [AtkNative]::Diag($ctrl[0]) }
} | ForEach-Object { L $_ }

Copy-Item -FromSession $s -Path 'C:\atk-lab\winrt-probe2.log' -Destination 'D:\lab\C-guest-winrt-interactive.log' -Force -ErrorAction SilentlyContinue
Remove-PSSession $s
Copy-Item $log "$coord\03-vm-interactive.txt" -Force
Copy-Item 'D:\lab\C-guest-winrt-interactive.log' "$coord\03-guest-winrt-interactive.log" -Force -ErrorAction SilentlyContinue
L 'DONE'