$out = 'D:\lab\m2-winrt.txt'
"=== $(Get-Date -Format o) ===" | Out-File $out -Encoding UTF8
function L($m) { $m | Out-File $out -Append -Encoding UTF8 }

$pw = ConvertTo-SecureString 'Passw0rd!' -AsPlainText -Force
$cred = New-Object System.Management.Automation.PSCredential('User', $pw)

$code = @'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Devices.Enumeration.DeviceInformation, Windows.Devices.Enumeration, ContentType=WindowsRuntime]
$null = [Windows.Devices.Lighting.LampArray, Windows.Devices.Lighting, ContentType=WindowsRuntime]

$asTask = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
    $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and
    $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
})[0]
function Await($op, $type) {
    $t = $asTask.MakeGenericMethod($type).Invoke($null, @($op))
    $t.Wait(5000) | Out-Null
    return $t.Result
}

$sel = [Windows.Devices.Lighting.LampArray]::GetDeviceSelector()
"selector=$sel"
$devs = Await ([Windows.Devices.Enumeration.DeviceInformation]::FindAllAsync($sel)) ([Windows.Devices.Enumeration.DeviceInformationCollection])
"count=$($devs.Count)"
foreach ($d in $devs) {
    "id=$($d.Id)"
    "name=$($d.Name) enabled=$($d.IsEnabled)"
    try {
        $la = Await ([Windows.Devices.Lighting.LampArray]::FromIdAsync($d.Id)) ([Windows.Devices.Lighting.LampArray])
        if ($la) { "FROMID OK LampCount=$($la.LampCount) Kind=$($la.LampArrayKind)" }
        else { "FromIdAsync returned null" }
    } catch {
        $ex = $_.Exception
        "FromIdAsync threw: $($ex.Message) HRESULT=0x$('{0:X8}' -f $ex.HResult)"
    }
}
'@

try {
    $s = New-PSSession -VMName ATKLampLab25H2 -Credential $cred -ErrorAction Stop
    Invoke-Command -Session $s -ScriptBlock ([scriptblock]::Create($code)) | ForEach-Object { L $_ }
    Remove-PSSession $s
} catch { L "EXCEPTION: $($_.Exception.Message)" }
L 'DONE'
