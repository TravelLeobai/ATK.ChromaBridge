# Read-only string extraction from Chroma SDK device-manager DLLs.
$outDir = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\C-vhf-chroma'
$log = Join-Path $outDir '04-chroma-devicemgr-strings.txt'
"=== $(Get-Date -Format o) ===" | Set-Content $log -Encoding UTF8
function L($m) { $m | Out-File $log -Append -Encoding UTF8 }
function Get-Strings([string]$path) {
    $bytes = [IO.File]::ReadAllBytes($path)
    $latin = [Text.Encoding]::GetEncoding('ISO-8859-1').GetString($bytes)
    $ascii = [regex]::Matches($latin, '[\x20-\x7E]{6,}') | ForEach-Object { $_.Value }
    $uni = [regex]::Matches($latin, '(?:[\x20-\x7E]\x00){6,}') | ForEach-Object { ($_.Value -replace '\x00','') }
    @($ascii) + @($uni) | Sort-Object -Unique
}
$bin = 'C:\Program Files (x86)\Razer Chroma SDK\bin'
foreach ($name in 'RzWDLDeviceManager.dll', 'RzDeviceManager.dll', 'RzSmartlightingDeviceManager.dll') {
    $t = Join-Path $bin $name
    L ''
    L ("===== {0} =====" -f $name)
    if (-not (Test-Path $t)) { L 'MISSING'; continue }
    $all = Get-Strings $t
    $all | Set-Content (Join-Path $outDir ("strings-" + $name + ".txt")) -Encoding UTF8
    L ("total unique strings: {0}" -f $all.Count)
    # curated keyword filter: device discovery / WDL / LampArray / VID / pipes / RPC
    $kw = 'LampArray|WDL|DynamicLighting|Dynamic Lighting|FromId|DeviceWatcher|DeviceInformation|VID_|PID_|1532|ContainerId|container|\\\\pipe|Global\\|Devices\.xml|DeviceAdded|DeviceRemoved|Enumerat|Discover|whitelist|Whitelist|Chroma|Studio|Connect|Register|HID|hid|usage|Usage|Lights'
    $all | Where-Object { $_ -match $kw } | Select-Object -First 250 | ForEach-Object { L $_ }
}
L 'DONE'
Write-Host "saved $log"