#requires -Version 5.1
[CmdletBinding()]
param([Parameter(Mandatory)][string]$RunDirectory)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
function Read-Record([string]$Name) {
    Get-Content -LiteralPath (Join-Path $RunDirectory $Name) -Raw -Encoding UTF8 | ConvertFrom-Json
}
function Assert-Record([bool]$Valid, [string]$Message) {
    if (!$Valid) { throw "M3 evidence failed - $Message" }
}
function Test-Advanced($Old,$New) {
    $delta = ([long]$New - [long]$Old + 4294967296L) % 4294967296L
    return ($delta -gt 0 -and $delta -lt 2147483648L)
}
$task = Read-Record 'task.json'
Assert-Record ($task.State -eq 'Ready' -and $task.LogonType -eq 'Interactive' -and $task.RunLevel -eq 'Limited' -and
    $null -ne $task.ExitCode -and $task.ExitCode -eq 0 -and $task.LastTaskResult -eq 0 -and !$task.Error -and $task.Removed -eq $true) 'guest task'
$j = Read-Record 'result.json'
Assert-Record ($j.command -ceq 'verify-roundtrip' -and $j.mode -ceq 'hardware-virtual' -and
    $j.containerId -eq 'f3a2c7d1-5b84-4e96-8c27-6d1f9a3b5e02' -and
    $j.instanceId -match '^\\\\\?\\HID#HID_DEVICE_SYSTEM_VHF(?:&Col[0-9A-F]{2})?#' -and
    $j.instanceId -notmatch 'VID_|PID_' -and $j.lampCount -in 63,126) 'wrong backend or device'
foreach ($focus in $j.focus,$j.endFocus) {
    Assert-Record ($focus.sessionId -eq 1 -and $focus.userInteractive -eq $true -and $focus.hwnd -gt 0 -and
        $focus.hwnd -eq $focus.foreground -and $focus.pid -eq $focus.foregroundPid -and $focus.pid -gt 0 -and
        $focus.pid -eq $j.focus.pid -and $focus.hwnd -eq $j.focus.hwnd) 'writer was not in the foreground'
}
Assert-Record ($j.matched -eq $true -and $j.available -eq $true -and $j.valid -eq $true -and
    ($j.flags -band 1) -eq 1 -and $j.sequence -ne 0 -and (Test-Advanced $j.baselineSequence $j.sequence) -and
    (Test-Advanced $j.before.committed $j.after.committed) -and $j.before.rejected -eq $j.after.rejected) 'stale, incomplete or rejected frame'
$pre = $j.before.diag
$post = $j.after.diag
$feature = Test-Advanced $pre.setFeature $post.setFeature
$output = Test-Advanced $pre.writeReport $post.writeReport
$colorReport = (($post.lastReportId -eq 4 -and $post.lastLen -in 50,51) -or ($post.lastReportId -eq 5 -and $post.lastLen -in 9,10))
Assert-Record ((Test-Advanced $pre.sequence $post.sequence) -and ($feature -or $output) -and $colorReport -and
    $post.lastStage -eq 3 -and $post.lastCompletion -eq 0 -and $post.vhfReturn -ge 0) 'missing completed VHF color callback'
Assert-Record ($j.received.Count -eq $j.lampCount -and $j.expected.Count -eq $j.lampCount) 'RGB array lengths'
$offset = if ($j.expected[0][0] -eq 80) { 0 } else { 1 }
for ($i=0; $i -lt $j.lampCount; $i++) {
    $k = ($i + $offset) % $j.lampCount
    $v = ($k * 37 + 40) % 216 + 40
    $half = [int][Math]::Floor($v / 2)
    $rgb = switch ($k % 6) {
        0 { $v,0,0 } 1 { 0,$v,0 } 2 { 0,0,$v }
        3 { $v,$half,0 } 4 { 0,$v,$half } 5 { $half,0,$v }
    }
    Assert-Record (($j.expected[$i] -join ',') -ceq ($rgb -join ',') -and
        ($j.received[$i] -join ',') -ceq ($rgb -join ',')) "lamp $i differs from the deterministic pattern"
}
foreach ($file in 'before.json','after.json') {
    $s = Read-Record $file
    Assert-Record ($s.command -ceq 'driver-snapshot' -and $s.mode -eq 'hardware-virtual' -and
        $s.deviceEpoch -eq $j.deviceEpoch -and $s.lampCount -eq $j.lampCount) "$file device identity"
}
"PASS virtual WinRT lamps=$($j.lampCount) frame=$($j.baselineSequence)->$($j.sequence) Seq=$($pre.sequence)->$($post.sequence) SetFeature=$($pre.setFeature)->$($post.setFeature) WriteReport=$($pre.writeReport)->$($post.writeReport) report=$($post.lastReportId)/$($post.lastLen)"
