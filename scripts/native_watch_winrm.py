import winrm
s = winrm.Session('http://172.19.171.89:5985/wsman', auth=('User', 'Passw0rd!'), transport='ntlm')
ps = r'''
$exe = 'C:\atk-lab\atkbridge-intensity.exe'
$rows = @()
for ($i = 0; $i -lt 12; $i++) {
  $r = (& $exe lamparray driver-snapshot --json) | ConvertFrom-Json
  $rows += "seq=$($r.sequence) setFeature=$($r.snapshot.diag.setFeature) committed=$($r.snapshot.committed) c0=$($r.rgb[0] -join ',') rej=$($r.snapshot.rejected) epoch=$($r.deviceEpoch)"
  Start-Sleep -Milliseconds 400
}
$rows
"--- razerwdl log tail ---"
Get-Content "$env:LOCALAPPDATA\Razer\RazerAppEngine\User Data\Logs\razerwdl.log" -Tail 12 -ErrorAction SilentlyContinue | ForEach-Object { $_.Substring(0, [Math]::Min(190, $_.Length)) }
"--- providers ---"
Get-ItemProperty 'HKCU:\Software\Microsoft\Lighting\Devices\HID#HID_DEVICE_SYSTEM_VHF&Col01#2&127c6283&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}\Providers' -ErrorAction SilentlyContinue | Select-Object -Property 1,2 | Format-List | Out-String
"razerwdl: " + ((Get-Process razerwdl -ErrorAction SilentlyContinue | ForEach-Object { $_.Id }) -join ',')
'''
r = s.run_ps(ps)
print(r.std_out.decode('utf-8', 'ignore')[:3500])
