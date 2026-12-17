#requires -Version 7.2
#requires -RunAsAdministrator
# ATKLampLab25H2 only. Without -Compare no provider settings are changed.
param([Parameter(Mandatory)][pscredential]$Credential,[switch]$Compare)
$ErrorActionPreference='Stop'
$path=Join-Path $PSScriptRoot ("native-check-"+[guid]::NewGuid().ToString('N')+".txt")
Write-Host "Log $path"
$s=New-PSSession -VMName ATKLampLab25H2 -Credential $Credential
try {
Invoke-Command -Session $s -ArgumentList ([bool]$Compare) -ScriptBlock { param($Compare)
$ErrorActionPreference='Stop'
$root='HKCU:\Software\Microsoft\Lighting'
$razer='RazerDynamicLighting_qemfkr3nbbywc'
$exe='C:\atk-lab\atkbridge-intensity.exe'
$log="$env:LOCALAPPDATA\Razer\RazerAppEngine\User Data\Logs\razerwdl.log"
if((Get-FileHash $exe).Hash -ne 'CBDE609EF8DDB768115943137C9FD212D205C9E2D99B8A4AC0583D4053E8DC26'){throw 'CLI mismatch'}
$dev=@(Get-PnpDevice -PresentOnly|Where-Object InstanceId -like 'HID\HID_DEVICE_SYSTEM_VHF&Col01\*'|Where-Object { [guid]((Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName 'DEVPKEY_Device_ContainerId' -ErrorAction SilentlyContinue).Data) -eq [guid]'F3A2C7D1-5B84-4E96-8C27-6D1F9A3B5E02' })
if($dev.Count -ne 1){Get-PnpDevice -PresentOnly |Where-Object InstanceId -like 'HID\HID_DEVICE_SYSTEM_VHF*' |ForEach-Object {"$($_.InstanceId) $((Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName 'DEVPKEY_Device_ContainerId').Data)"};throw 'virtual HID count'}
$exact=$dev[0].InstanceId.Replace('\','#')+'#{4d1e55b2-f16f-11cf-88cb-001111000030}'
$key=@(Get-ChildItem "$root\Devices"|Where-Object PSChildName -eq $exact)
if($key.Count -ne 1){reg.exe query HKCU\Software\Microsoft\Lighting /s;throw 'target count'}
$path=$key[0].PSPath
$pk="$path\Providers"
function Read-LampSample {
 $line=& $exe lamparray driver-snapshot --json
 $r=$line|ConvertFrom-Json
 if($LASTEXITCODE -or $r.lampCount -ne 63 -or $r.mode -ne 'hardware-virtual'){throw 'unexpected snapshot'}
 [pscustomobject]@{utc=[datetime]::UtcNow.ToString('o');data=$r}|ConvertTo-Json -Depth 10 -Compress
}
function Read-RazerState {
 Get-Content -LiteralPath $log -Tail 400 | Select-String 'IsAvailable=|OnDeviceAvailabilityChanged|Effect\]|[Ee]rror|_open"' | Select-Object -Last 6 |ForEach-Object {$_.Line.Substring(0,[Math]::Min(208,$_.Line.Length))}
}
function Read-Providers{
 "Target $($key[0].Name)"
 foreach($a in @($root,$path,"$root\Providers",$pk)){
 if(Test-Path $a){$item=Get-Item $a;"$($item.Name)";foreach($p in $item.Property){"$p=$($item.GetValue($p))"}}
 }
}
"User $env:USERNAME"
Get-AppxPackage RazerDynamicLighting -ErrorAction SilentlyContinue|ForEach-Object {"Package $($_.PackageFamilyName) $($_.Status) $($_.InstallLocation)"}
Get-Process -Name razerwdl,RzWDLDeviceManager,RzSDKService,atkbridge -ErrorAction SilentlyContinue |ForEach-Object {"$($_.ProcessName) $($_.Id) $($_.SessionId)"}
Get-PnpDevice -PresentOnly | Where-Object {$_.FriendlyName -match 'ATK FUZZY|VirtualLamp|Chroma Bridge' -or $_.InstanceId -like 'HID\HID_DEVICE_SYSTEM_VHF*'} | ForEach-Object {"$($_.FriendlyName) $($_.Status) $($_.InstanceId)"}
Read-Providers
Read-RazerState
Read-LampSample

if($env:USERNAME -ne 'User' -or (Get-Process atkbridge -ErrorAction SilentlyContinue)){throw 'wrong user or writer active'}
if(!$dev[0].Status -or $dev[0].Status -ne 'OK'){throw 'bad status'}
if((Get-Item $pk).GetValue('1') -ne $razer -or (Get-Item $pk).GetValue('2') -ne 'WindowsLighting'){throw 'not Razer first'}
$driver=Get-CimInstance Win32_SystemDriver -Filter "Name='ATKVLamp'"
"driver $($driver.State) $($driver.PathName)"
Get-ChildItem 'C:\atk-lab\pkg-intensity\*' -File|Where-Object Extension -in '.sys','.cat'|ForEach-Object {"$($_.Name) signer=$((Get-AuthenticodeSignature $_.FullName).SignerCertificate.Subject)"}
function Write-Block([string]$tag,[int]$seconds){
 "phase=$tag"
 $t=[Diagnostics.Stopwatch]::StartNew()
 while($t.Elapsed.TotalSeconds -lt $seconds){Read-LampSample;Start-Sleep -Milliseconds 180}
 Read-RazerState
}
function Switch-Controller([string]$first,[string]$second){
 Set-ItemProperty -LiteralPath $pk -Name '1' -Value $first
 Set-ItemProperty -LiteralPath $pk -Name '2' -Value $second
}
Write-Block 'razer-before' 5
if(!$Compare){return}
if((Get-Item $pk).ValueCount -ne 2){throw "unexpected controller count"}
$backup="C:\atk-lab\wdl-precheck-$([guid]::NewGuid()).reg";reg.exe export ($key[0].Name+"\Providers") $backup;if($LASTEXITCODE){throw "backup failed"};"backup=$backup"
try {
 Switch-Controller 'WindowsLighting' $razer
 Start-Sleep -Milliseconds 700
 Write-Block 'windows' 3
}finally{Switch-Controller $razer 'WindowsLighting'}
Start-Sleep -Milliseconds 600
Write-Block 'razer-after' 14
Read-Providers

} | ForEach-Object {$_|Add-Content -LiteralPath $path -Encoding utf8}
} finally {Remove-PSSession $s}
