#requires -Version 7.2
#requires -RunAsAdministrator
[CmdletBinding()]
param(
    [Parameter(Mandatory)][pscredential]$Credential,
    [Parameter(Mandatory)][string]$Binary,
    [Parameter(Mandatory)][string]$LogRoot,
    [switch]$SyncKeyboard
)
$ErrorActionPreference='Stop'
$vm='ATKLampLab25H2'
$id='Studio63-'+[guid]::NewGuid().ToString('N')
$dir="C:\atk-lab\$id"
$out=Join-Path $LogRoot $id
$null=New-Item -ItemType Directory -Path $out
$exe=(Resolve-Path -LiteralPath $Binary).Path
$hash=(Get-FileHash -LiteralPath $exe).Hash
$live=Join-Path $out 'rgb.json'
$session=$null
$child=$null
$watch=[Diagnostics.Stopwatch]::StartNew()
$utf8=[Text.UTF8Encoding]::new($false)
$last=0
$count=0
$prev=''
$changed=0
try {
    $session=New-PSSession -VMName $vm -Credential $Credential
    Invoke-Command -Session $session -ArgumentList $dir -ScriptBlock {
        param($dir)
        $ErrorActionPreference='Stop'
        if(!(Get-Process explorer | Where-Object SessionId -eq 1)){throw 'Console user missing'}
        if(!(Get-Process RazerAppEngine | Where-Object SessionId -eq 1)){throw 'Chroma unavailable'}
        $null=New-Item -ItemType Directory -Path $dir
    }
    Copy-Item -ToSession $session -LiteralPath $exe -Destination "$dir\atkbridge.exe"
    Invoke-Command -Session $session -ArgumentList $dir,$id,$hash -ScriptBlock {
        param($dir,$id,$hash)
        $ErrorActionPreference='Stop'
        if((Get-FileHash "$dir\atkbridge.exe").Hash -ne $hash){throw 'Binary hash mismatch'}
        # Keep Windows Terminal off the calibrated rectangle. The relay
        # itself creates a small foreground control window above the keys.
        $launch=@'
$w=New-Object -ComObject WScript.Shell
$null=$w.AppActivate('Razer Chroma')
Start-Sleep -Milliseconds 950
$p=Start-Process -FilePath (Join-Path $env:SystemRoot 'System32\cmd.exe') -ArgumentList '/d /c __DIR__\atkbridge.exe lamparray studio-relay --json 1>__DIR__\frames.jsonl 2>__DIR__\relay.log' -WindowStyle Hidden -PassThru -Wait
exit $p.ExitCode
'@
        $argsLine='-NoProfile -NonInteractive -WindowStyle Hidden -Command "' + $launch.Replace('__DIR__',$dir).Replace([char]13,' ').Replace([char]10,';') + '"'
        $action=New-ScheduledTaskAction -Execute "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -Argument $argsLine
        $principal=New-ScheduledTaskPrincipal -UserId User -LogonType Interactive -RunLevel Limited
        $null=Register-ScheduledTask -TaskName $id -Action $action -Principal $principal
        $stream=$null
        try{
            Start-ScheduledTask -TaskName $id
            $timer=[Diagnostics.Stopwatch]::StartNew()
            # Avoid blocking live delivery on repeated Task Scheduler queries.
            $lastCheck=-1
            $lastDelivery=0
            $pending=''
            while($timer.Elapsed.TotalSeconds -lt 48){
                if(!$stream -and (Test-Path "$dir\frames.jsonl")){
                    $f=[IO.File]::Open("$dir\frames.jsonl",'Open','Read','ReadWrite')
                    $stream=New-Object IO.StreamReader($f)
                }
                if($stream){
                    $pending+=$stream.ReadToEnd()
                    while(($cut=$pending.IndexOf([char]10)) -ge 0){
                        $lastDelivery=$timer.ElapsedMilliseconds
                        $pending.Substring(0,$cut).TrimEnd()
                        $pending=$pending.Substring($cut+1)
                    }
                }
                # A scheduler call can take over a second on this VM. Poll
                # only in silence, never while the relay is delivering data.
                if($timer.ElapsedMilliseconds-$lastDelivery -gt 1700 -and $timer.ElapsedMilliseconds-$lastCheck -gt 1400 -and ($lastDelivery -gt 0 -or $timer.ElapsedMilliseconds -gt 15000)){
                    $lastCheck=$timer.ElapsedMilliseconds
                    if((Get-ScheduledTask -TaskName $id).State -eq 'Ready'){
                        if($stream){$pending+=$stream.ReadToEnd()}
                        if($pending.Trim()){$pending.Trim() -split '\r?\n'}
                        $result=(Get-ScheduledTaskInfo -TaskName $id).LastTaskResult
                        if($result -ne 0){throw "relay exit $result $(Get-Content $dir\relay.log -Tail 2)"}
                        return
                    }
                }
                Start-Sleep -Milliseconds 25
            }
            throw 'Timed out'
        }finally{
            if($stream){$stream.Dispose()}
            if((Get-ScheduledTask -TaskName $id).State -eq 'Running'){
                Stop-ScheduledTask -TaskName $id
            }
            Unregister-ScheduledTask -TaskName $id -Confirm:$false
        }
    } | ForEach-Object {
        $raw=[string]$_
        $frame=$raw|ConvertFrom-Json
        $rgb=ConvertTo-Json -InputObject $frame.rgb -Compress
        if($frame.rgb.Count -ne 63 -or $rgb -ne (ConvertTo-Json -InputObject $frame.expected -Compress)){throw 'RGB mismatch'}
        if($count -and $frame.ms -le $lastMs){throw 'Out-of-order sample'}
        $lastMs=$frame.ms
        if($frame.source -eq 'studio-hold'){
            if(!$count -or $frame.seq -ne $last -or $rgb -ne $prev){throw 'Invalid held frame'}
        }elseif($frame.source -ne 'studio-preview' -or $frame.seq -le $last -or
           $frame.after.rejected -ne $frame.before.rejected -or $frame.after.diag.setFeature -le $frame.before.diag.setFeature -or
           $frame.after.diag.sequence -le $frame.before.diag.sequence -or
           $frame.after.diag.lastCompletion -ne 0 -or $frame.after.diag.lastStage -ne 3){throw 'Invalid VHF evidence'}
        $last=$frame.seq
        if($prev -ne $rgb){$changed++}
        $prev=$rgb
        $count++
        [IO.File]::AppendAllText("$out\frames.jsonl",$raw+[Environment]::NewLine,$utf8)
        if($count -eq 1){$firstReceived=$watch.ElapsedMilliseconds; $epoch=$frame.epoch; $startMs=$frame.ms}
        if($epoch -ne $frame.epoch){throw 'VHF epoch changed'}
        $lag=$watch.ElapsedMilliseconds-$firstReceived-($frame.ms-$startMs)
        # The first response can include a startup delay. Earlier delivery
        # improves the reference point and is never a stale frame.
        if($count -eq 1 -or $lag -lt $minimum){$minimum=$lag}
        $backlog=$lag-$minimum
        [IO.File]::AppendAllText("$out\timing.csv","$($frame.seq),$($watch.ElapsedMilliseconds),$($frame.ms),$backlog"+[Environment]::NewLine,$utf8)
        if($SyncKeyboard -and $backlog -lt 700){
            [IO.File]::WriteAllText("$live.new",$rgb,$utf8)
            [IO.File]::Move("$live.new",$live,$true)
            if(!$child -and $count -ge 4 -and $changed -ge 2 -and $frame.ms -lt 5500 -and ($watch.ElapsedMilliseconds-$firstReceived) -ge 350){
                $child=Start-Process -FilePath $exe -WindowStyle Hidden -PassThru -ArgumentList "velota-test live `"$live`" --require-real --allow-write --hold-ms 5000 --state-file `"$out\before.json`"" -RedirectStandardOutput "$out\physical.json" -RedirectStandardError "$out\physical.log"
            }
        }
    }
    if($count -lt 2){throw 'No verified changing frames'}
    if($SyncKeyboard -and !$child){throw 'Insufficient fresh frames for real output'}
}finally{
    if($child){$child.WaitForExit()}
    if($session){
        Copy-Item -FromSession $session -LiteralPath "$dir\relay.log" -Destination $out -ErrorAction SilentlyContinue
        Remove-PSSession $session
    }
    "Verified $count samples, $changed changes. Log $out"
}
if($child -and $child.ExitCode -ne 0){throw "Physical stream stopped with code $($child.ExitCode)"}
