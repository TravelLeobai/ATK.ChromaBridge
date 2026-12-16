# Read-only string extraction from Razer WDL binaries (no injection, no loading).
$ErrorActionPreference = 'Continue'
$outDir = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\C-vhf-chroma'
$log = Join-Path $outDir '04-razer-wdl-strings.txt'
"=== $(Get-Date -Format o) === read-only string extraction" | Set-Content $log -Encoding UTF8

function L($m) { $m | Out-File $log -Append -Encoding UTF8 }

# 1. locate WDL / device-manager binaries
L '--- binary search ---'
foreach ($root in 'C:\Program Files\Razer', 'C:\Program Files (x86)\Razer', 'C:\ProgramData\Razer') {
    Get-ChildItem $root -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match 'WDL|DeviceManager|SmartLighting|IoT' -and -not $_.PSIsContainer } |
        ForEach-Object { L ("{0}  {1}" -f $_.FullName, $_.Length) }
}

# 2. strings from the two LampArray binaries
function Get-Strings([string]$path) {
    $bytes = [IO.File]::ReadAllBytes($path)
    $latin = [Text.Encoding]::GetEncoding('ISO-8859-1').GetString($bytes)
    $ascii = [regex]::Matches($latin, '[\x20-\x7E]{6,}') | ForEach-Object { $_.Value }
    $uni = [regex]::Matches($latin, '(?:[\x20-\x7E]\x00){6,}') | ForEach-Object { ($_.Value -replace '\x00','') }
    @($ascii) + @($uni) | Sort-Object -Unique
}

$targets = @(
    "$env:LOCALAPPDATA\Razer\RazerAppEngine\User Data\Apps\Common\LampArray\rz_lamp_array_v1.0.46.0.dll",
    "$env:LOCALAPPDATA\Razer\RazerAppEngine\User Data\Apps\Common\LampArray\razerwdl.exe"
)
$keywords = 'LampArray|FromId|DeviceWatcher|DeviceInformation|DynamicLighting|Dynamic Lighting|Chroma|WDL|Lighting|HidD|HID\\|UsagePage|InterfaceClassGuid|ContainerId|Studio|Connect|VID_|PID_|Razer|lighting|lamp'
foreach ($t in $targets) {
    L ''
    L ("--- strings matching keywords: {0} ---" -f $t)
    if (-not (Test-Path $t)) { L 'MISSING'; continue }
    $all = Get-Strings $t
    $all | Set-Content (Join-Path $outDir ("strings-" + [IO.Path]::GetFileName($t) + ".txt")) -Encoding UTF8
    L ("total unique strings: {0}" -f $all.Count)
    $all | Where-Object { $_ -match $keywords } | Select-Object -First 400 | ForEach-Object { L $_ }
}
L 'DONE'
Write-Host "saved $log"