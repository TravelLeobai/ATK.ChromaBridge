# Read-only string extraction from Windows.Devices.Lights.dll to find what
# LampArray.FromIdAsync waits on (service / device property / COM class / RPC).
$outDir = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\C-vhf-chroma'
$log = Join-Path $outDir '07-lights-dll-strings.txt'
"=== $(Get-Date -Format o) ===" | Set-Content $log -Encoding UTF8
function L($m) { $m | Out-File $log -Append -Encoding UTF8 }
$t = "$env:SystemRoot\System32\Windows.Devices.Lights.dll"
L ("target: {0}  exists={1}  size={2}" -f $t, (Test-Path $t), (Get-Item $t -ErrorAction SilentlyContinue).Length)
$vi = (Get-Item $t).VersionInfo
L ("FileVersion={0} ProductVersion={1}" -f $vi.FileVersion, $vi.ProductVersion)
$bytes = [IO.File]::ReadAllBytes($t)
$latin = [Text.Encoding]::GetEncoding('ISO-8859-1').GetString($bytes)
$ascii = [regex]::Matches($latin, '[\x20-\x7E]{5,}') | ForEach-Object { $_.Value }
$uni = [regex]::Matches($latin, '(?:[\x20-\x7E]\x00){5,}') | ForEach-Object { ($_.Value -replace '\x00','') }
$all = @($ascii) + @($uni) | Sort-Object -Unique
$all | Set-Content (Join-Path $outDir 'strings-Windows.Devices.Lights.dll.txt') -Encoding UTF8
L ("total unique strings: {0}" -f $all.Count)
$kw = 'Service|service|Lighting|LampArray|FromId|DeviceWatcher|DeviceInformation|ContainerId|container|Property|PROPERTY|System\.|Wait|wait|Sleep|Poll|poll|Ready|ready|Enabled|enabled|\\\\pipe|Global\\|Local\\|RPC|rpc|Activat|ClassId|CLSID|Broker|broker|Provider|provider|HID|hid|Feature|FEATURE|Output|OUTPUT|Interface|interface|Guid|GUID|Timeout|timeout|Retry|retry|\\\\Device|PnP|DevNode|CM_|HidD|HidP|CreateFile|Ioctl|IOCTL'
L '--- keyword-filtered ---'
$all | Where-Object { $_ -match $kw } | Select-Object -First 400 | ForEach-Object { L $_ }
L 'DONE'
Write-Host "saved $log"