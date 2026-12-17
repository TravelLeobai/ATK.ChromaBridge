import winrm
s = winrm.Session('http://172.19.171.89:5985/wsman', auth=('User', 'Passw0rd!'), transport='ntlm')
ps = r'''
$pk='HKCU:\Software\Microsoft\Lighting\Devices\HID#HID_DEVICE_SYSTEM_VHF&Col01#2&127c6283&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}\Providers'
$razer='RazerDynamicLighting_qemfkr3nbbywc'
$exe='C:\atk-lab\atkbridge-intensity.exe'
$p=Get-ItemProperty $pk
"before: 1=$($p.1) 2=$($p.2)"
function Snap { $r=(& $exe lamparray driver-snapshot --json)|ConvertFrom-Json; "seq=$($r.sequence) setf=$($r.snapshot.diag.setFeature) rej=$($r.snapshot.rejected) c0=$($r.rgb[0] -join ',') epoch=$($r.deviceEpoch) valid=$($r.valid)" }
function Block($tag,[double]$sec){ $rows=@(); $t=[Diagnostics.Stopwatch]::StartNew(); while($t.Elapsed.TotalSeconds -lt $sec){ $rows += Snap; Start-Sleep -Milliseconds 250 }; "phase=$tag : " + (($rows | Select-Object -Unique) -join ' || ') }
Block 'razer-before' 4
Set-ItemProperty -Path $pk -Name '1' -Value 'WindowsLighting'
Set-ItemProperty -Path $pk -Name '2' -Value $razer
Start-Sleep -Milliseconds 700
Block 'windows' 3
Set-ItemProperty -Path $pk -Name '1' -Value $razer
Set-ItemProperty -Path $pk -Name '2' -Value 'WindowsLighting'
Start-Sleep -Milliseconds 600
Block 'razer-after' 14
$p2=Get-ItemProperty $pk
"after: 1=$($p2.1) 2=$($p2.2)"
"--- razerwdl tail ---"
Get-Content "$env:LOCALAPPDATA\Razer\RazerAppEngine\User Data\Logs\razerwdl.log" -Tail 10 -ErrorAction SilentlyContinue | ForEach-Object { $_.Substring(0,[Math]::Min(170,$_.Length)) }
'''
r = s.run_ps(ps)
print(r.std_out.decode('utf-8', 'ignore')[:5000])
