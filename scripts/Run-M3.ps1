#requires -Version 5.1
#requires -RunAsAdministrator
<#
  ATKLampLab25H2 only. The host uses PowerShell Direct to stage one binary.
  The writer runs in the already signed-in limited guest session, never here.
  No driver install, VM restart, autologon, policy changes or physical writes.
#>
[CmdletBinding()]
param(
    [pscredential]$Credential,
    [string]$Binary = (Join-Path $PSScriptRoot 'atkbridge.exe'),
    [string]$LogRoot = (Join-Path $PSScriptRoot 'runs'),
    [ValidateRange(1,3)][int]$Runs = 1,
    [ValidateRange(0,600)][int]$WaitForConsoleSeconds = 0
)
$ErrorActionPreference = 'Stop'
$vm = 'ATKLampLab25H2'
$id = 'AtkM3-' + [guid]::NewGuid().ToString('N')
$guestDir = "C:\atk-lab\$id"
$out = Join-Path $LogRoot $id
New-Item -ItemType Directory -Path $out -Force | Out-Null
$hostLog = Join-Path $out 'host.log'
function Write-LabEvent([string]$Message) {
    $line = "$(Get-Date -Format o) $Message"
    $line | Out-File -FilePath $hostLog -Encoding utf8 -Append
    Write-Host $line
}
$session = $null
try {
    $sha = (Get-FileHash -LiteralPath $Binary -Algorithm SHA256).Hash
    Write-LabEvent "vm=$vm id=$id guest=$guestDir sha256=$sha"
    $machine = Get-VM -Name $vm -ErrorAction Stop
    if ($machine.State -ne 'Running') { throw "$vm must already be running." }
    if (!$Credential) { $Credential = Get-Credential -UserName User -Message "$vm guest account" }
    $session = New-PSSession -VMName $vm -Credential $Credential -ErrorAction Stop
    $guest = Invoke-Command -Session $session -ArgumentList $guestDir -ScriptBlock {
        param($dir)
        $ErrorActionPreference = 'Stop'
        $explorer = @(Get-Process -Name explorer -ErrorAction Ignore | Select-Object -ExpandProperty SessionId -Unique)
        $device = @(Get-PnpDevice -PresentOnly -Class ATKChromaBridge -ErrorAction SilentlyContinue |
            Select-Object InstanceId,Status,FriendlyName)
        $service = Get-CimInstance Win32_SystemDriver -Filter "Name='ATKVLamp'"
        $image = [string]$service.PathName
        $image = $image.Trim('"').Replace('\SystemRoot\', "$env:SystemRoot\").Replace('\??\', '')
        $hash = if ($image -and (Test-Path -LiteralPath $image -PathType Leaf)) {
            (Get-FileHash -LiteralPath $image -Algorithm SHA256).Hash
        }
        New-Item -ItemType Directory -Path $dir | Out-Null
        [pscustomobject]@{
            Build = [Environment]::OSVersion.Version.ToString()
            SessionIds = $explorer
            Sessions = (query.exe session | Out-String)
            Devices = $device
            DriverState = $service.State
            DriverSha256 = $hash
            SystemVcRuntime = Test-Path -LiteralPath "$env:SystemRoot\System32\VCRUNTIME140.dll"
            LabVcRuntime = Test-Path -LiteralPath "C:\atk-lab\VCRUNTIME140.dll"
            Boot = (Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToString('o')
        }
    }
    $guest | Select-Object Build,SessionIds,Sessions,Devices,DriverState,DriverSha256,SystemVcRuntime,LabVcRuntime,Boot |
        ConvertTo-Json -Depth 6 | Set-Content -LiteralPath "$out\guest.json" -Encoding UTF8
    Write-LabEvent "PS Direct connected. explorer sessions=$($guest.SessionIds -join ',') driver=$($guest.DriverState) sha256=$($guest.DriverSha256)"
    if (1 -notin $guest.SessionIds) { throw 'No signed-in Explorer desktop in the lab console session 1. See guest.json.' }
    if ($guest.DriverState -ne 'Running') { throw 'ATKVLamp is not running. No driver changes made.' }
    Copy-Item -LiteralPath $Binary -Destination "$guestDir\atkbridge.exe" -ToSession $session
    $remoteHash = Invoke-Command -Session $session -ArgumentList $guestDir -ScriptBlock {
        param($dir)
        (Get-FileHash -LiteralPath "$dir\atkbridge.exe" -Algorithm SHA256).Hash
    }
    if ($sha -ne $remoteHash) { throw 'Guest binary checksum mismatch.' }
    $passes = 0
    $waited = $false
    for ($run = 1; $passes -lt $Runs; $run++) {
        $runDir = "$guestDir\run-$run"
        $dest = Join-Path $out "run-$run"
        New-Item -ItemType Directory -Path $dest | Out-Null
        Write-LabEvent "run=$run staging interactive limited task. The ATK M3 window may need focus in VMConnect."
        $result = Invoke-Command -Session $session -ArgumentList $guestDir,$runDir,"$id-$run" -ScriptBlock {
            param($base,$dir,$name)
            $ErrorActionPreference = 'Stop'
            $exe = "$base\atkbridge.exe"
            New-Item -ItemType Directory -Path $dir | Out-Null
            $meta = [ordered]@{
                Task = $name
                LogonType = 'Interactive'
                RunLevel = 'Limited'
                Start = (Get-Date).ToString('o')
                State = 'NotStarted'
                ExitCode = $null
                Error = $null
                Removed = $false
            }
            function Save-DriverSnapshot([string]$Label) {
                $json = & $exe lamparray driver-snapshot --json
                if ($LASTEXITCODE -eq -1073741515) {
                    throw '0xC0000135 DLL not found. Rebuild the guest executable with a static CRT.'
                }
                if ($LASTEXITCODE -ne 0) { throw "driver-snapshot $Label exit=$LASTEXITCODE" }
                $json | Set-Content -LiteralPath "$dir\$Label.json" -Encoding UTF8
            }
            $registered = $false
            try {
                Save-DriverSnapshot 'before'
                $user = [Security.Principal.WindowsIdentity]::GetCurrent().Name
                $principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
                # Paths below consist only of a fixed prefix, a GUID and a run number.
                # Native redirection preserves UTF-8 and the writer's exit status.
                $arguments = "/d /c $exe lamparray verify-roundtrip --json 1>$dir\result.json 2>$dir\m3-fg.log"
                $action = New-ScheduledTaskAction -Execute "$env:SystemRoot\System32\cmd.exe" -Argument $arguments -WorkingDirectory $dir
                $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Seconds 100)
                Register-ScheduledTask -TaskName $name -Action $action -Settings $settings -Principal $principal | Out-Null
                $registered = $true
                Start-ScheduledTask -TaskName $name
                $elapsed = [Diagnostics.Stopwatch]::StartNew()
                do {
                    Start-Sleep -Milliseconds 250
                    $state = [string](Get-ScheduledTask -TaskName $name).State
                    $info = Get-ScheduledTaskInfo -TaskName $name
                    $meta.State = $state
                    $meta.LastRunTime = $info.LastRunTime.ToString('o')
                    $meta.LastTaskResult = $info.LastTaskResult
                    if ($state -eq 'Ready' -and $info.LastRunTime.Year -gt 2000 -and $info.LastTaskResult -notin 267009,267011) {
                        $meta.ExitCode = $info.LastTaskResult
                        break
                    }
                    if ($elapsed.Elapsed.TotalSeconds -gt 90) { throw "Guest task timeout in $state" }
                } while ($true)
            } catch {
                $meta.Error = $_.Exception.Message
            } finally {
                if ($registered) {
                    try {
                        if ((Get-ScheduledTask -TaskName $name).State -eq 'Running') {
                            Stop-ScheduledTask -TaskName $name
                        }
                        # Task Scheduler can stop cmd.exe without closing a blocked
                        # child. Only the EXE staged under this unique run ID belongs to us.
                        if ($null -eq $meta.ExitCode) {
                            foreach ($child in @(Get-Process -Name atkbridge -ErrorAction Ignore |
                                Where-Object { $_.Path -eq $exe })) {
                                $meta.StoppedWriterPid = $child.Id
                                $child.Kill()
                                if (!$child.WaitForExit(5000)) { throw 'Timed-out writer did not exit' }
                            }
                        }
                    } catch { $meta.Error = "$($meta.Error) cleanup $($_.Exception.Message)" }
                    try {
                        Unregister-ScheduledTask -TaskName $name -Confirm:$false
                        $meta.Removed = $true
                    } catch { $meta.Error = "$($meta.Error) unregister $($_.Exception.Message)" }
                }
                try { Save-DriverSnapshot 'after' } catch { $meta.Error = "$($meta.Error) $($_.Exception.Message)" }
                $meta.End = (Get-Date).ToString('o')
                $meta | ConvertTo-Json | Set-Content -LiteralPath "$dir\task.json" -Encoding UTF8
            }
            [pscustomobject]$meta
        }
        Write-LabEvent "run=$run state=$($result.State) result=$($result.LastTaskResult) exit=$($result.ExitCode) removed=$($result.Removed) error=$($result.Error)"
        # Fetch metadata and both snapshots even if a single trace is unavailable.
        foreach ($name in 'task.json','before.json','after.json','m3-fg.log','result.json') {
            try {
                Copy-Item -FromSession $session -LiteralPath "$runDir\$name" -Destination $dest
            } catch {
                Write-LabEvent "run=$run could not copy $name - $($_.Exception.Message)"
            }
        }
        if ($result.Error -or $null -eq $result.ExitCode -or $result.ExitCode -ne 0 -or !$result.Removed) {
            Write-LabEvent "run=$run FAILED. Inspect $dest\m3-fg.log and task.json"
            # VMConnect Enhanced Session is a remote desktop. If requested,
            # allow the operator to switch to Basic mode without another UAC.
            # Never sign in, disconnect sessions, or change VM settings here.
            $trace = Get-Content -LiteralPath "$dest\m3-fg.log" -Raw -ErrorAction SilentlyContinue
            if (!$waited -and $WaitForConsoleSeconds -gt 0 -and $result.Removed -and
                $trace -match 'control unavailable|foreground timeout|no fresh valid frame|was not found|FromIdAsync timed out|FromIdAsync failed' -and
                $guest.Sessions -notmatch '(?m)^\s*console\s+\S+\s+1\s+Active') {
                $waited = $true
                $limit = [Diagnostics.Stopwatch]::StartNew()
                Write-LabEvent "Waiting up to $WaitForConsoleSeconds seconds for the same lab user in active console session 1"
                do {
                    Start-Sleep -Seconds 3
                    $sessions = Invoke-Command -Session $session -ScriptBlock { query.exe session | Out-String }
                    if ($sessions -match '(?m)^\s*console\s+\S+\s+1\s+Active') {
                        $sessions | Set-Content "$out\console-session.txt" -Encoding UTF8
                        Write-LabEvent 'Detected active console session 1, repeating the test'
                        Start-Sleep -Seconds 4
                        break
                    }
                } while ($limit.Elapsed.TotalSeconds -lt $WaitForConsoleSeconds)
                if ($sessions -match '(?m)^\s*console\s+\S+\s+1\s+Active') { continue }
            }
            break
        }
        $verified = & "$PSScriptRoot\Test-M3Result.ps1" -RunDirectory $dest
        Write-LabEvent "run=$run $verified"
        $passes++
        if ($passes -lt $Runs) { Start-Sleep -Milliseconds 700 }
    }
    if ($passes -ne $Runs) { throw "Only $passes of $Runs requested rounds verified." }
    Write-LabEvent "All $Runs virtual roundtrip(s) verified."
} catch {
    Write-LabEvent "ERROR $($_.Exception.Message)"
    throw
} finally {
    if ($session) { Remove-PSSession -Session $session }
    Write-LabEvent 'PowerShell Direct session closed.'
}
