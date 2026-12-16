# Guest WinRT probe: does LampArray.FromIdAsync complete for the virtual device?
# Runs as a separate guest process; the host kills it after a watchdog deadline.
# Every step is timestamped into C:\atk-lab\winrt-probe2.log so a hang is visible.
$log = 'C:\atk-lab\winrt-probe2.log'
function L($m) {
    $line = '{0} {1}' -f (Get-Date -Format 'HH:mm:ss.fff'), $m
    Add-Content -Path $log -Value $line -Encoding UTF8
    Write-Output $line
}
"=== probe start $(Get-Date -Format o) ===" | Set-Content $log -Encoding UTF8
L ("pid={0} session={1} userInteractive={2} apartment={3} psversion={4}" -f $PID, (Get-Process -Id $PID).SessionId, [Environment]::UserInteractive, [Threading.Thread]::CurrentThread.GetApartmentState(), $PSVersionTable.PSVersion)

try {
    Add-Type -AssemblyName System.Runtime.WindowsRuntime
    $asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
        $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
    })[0]
    if ($null -eq $asTaskGeneric) { L 'FATAL: AsTask(IAsyncOperation<T>) not found'; exit 2 }

    function AwaitOp($op, $resultType, $timeoutMs) {
        $asTask = $asTaskGeneric.MakeGenericMethod($resultType)
        $t = $asTask.Invoke($null, @($op))
        if (-not $t.Wait($timeoutMs)) { return @{ TimedOut = $true } }
        if ($t.IsFaulted) { return @{ Faulted = $true; Error = ($t.Exception.InnerException.Message) } }
        return @{ TimedOut = $false; Result = $t.Result }
    }

    [void][Windows.Devices.Lights.LampArray, Windows.Devices.Lights, ContentType = WindowsRuntime]
    [void][Windows.Devices.Enumeration.DeviceInformation, Windows.Devices.Enumeration, ContentType = WindowsRuntime]
    [void][Windows.Devices.Enumeration.DeviceInformationCollection, Windows.Devices.Enumeration, ContentType = WindowsRuntime]
    L 'WinRT types loaded (Windows.Devices.Lights.LampArray)'

    $sel = [Windows.Devices.Lights.LampArray]::GetDeviceSelector()
    L ("GetDeviceSelector() = " + $sel)

    # 1) AQS with the LampArray selector
    L 'FindAllAsync(selector) starting'
    $r = AwaitOp ([Windows.Devices.Enumeration.DeviceInformation]::FindAllAsync($sel)) ([Windows.Devices.Enumeration.DeviceInformationCollection]) 20000
    if ($r.TimedOut) { L 'FindAllAsync(selector) TIMED OUT after 20s' }
    elseif ($r.Faulted) { L ("FindAllAsync(selector) FAULTED: " + $r.Error) }
    else {
        $coll = $r.Result
        L ("FindAllAsync(selector) count=" + $coll.Count)
        foreach ($d in $coll) {
            L ("  id=" + $d.Id)
            L ("  name=" + $d.Name + " isEnabled=" + $d.IsEnabled + " isPresent=" + $d.IsPresent)
            try {
                foreach ($pn in 'System.Devices.ContainerId', 'System.Devices.InterfaceClassGuid', 'System.Devices.DeviceInstanceId') {
                    $v = $d.Properties[$pn]
                    L ("  prop " + $pn + " = " + $v)
                }
            } catch { L ("  prop read error: " + $_.Exception.Message) }
        }
        # 2) FromIdAsync on every match (usually one)
        foreach ($d in $coll) {
            L ("FromIdAsync starting for " + $d.Id)
            $sw = [Diagnostics.Stopwatch]::StartNew()
            $fr = AwaitOp ([Windows.Devices.Lights.LampArray]::FromIdAsync($d.Id)) ([Windows.Devices.Lights.LampArray]) 25000
            $sw.Stop()
            if ($fr.TimedOut) { L ("FromIdAsync TIMED OUT after 25s (elapsed {0}ms)" -f $sw.ElapsedMilliseconds) }
            elseif ($fr.Faulted) { L ("FromIdAsync FAULTED after {0}ms: {1}" -f $sw.ElapsedMilliseconds, $fr.Error) }
            elseif ($null -eq $fr.Result) { L ("FromIdAsync returned NULL after {0}ms" -f $sw.ElapsedMilliseconds) }
            else {
                $la = $fr.Result
                L ("FromIdAsync OK after {0}ms: LampCount={1} IsEnabled={2} BrightnessLevel={3} Kind={4}" -f $sw.ElapsedMilliseconds, $la.LampCount, $la.IsEnabled, $la.BrightnessLevel, $la.Kind)
                try { L ("  HardwareProductId={0} HardwareVendorId={1} DeviceId={2}" -f $la.HardwareProductId, $la.HardwareVendorId, $la.DeviceId) } catch { L '  hw prop read error' }
            }
        }
    }

    # 3) Broad enumeration: is the VHF HID interface visible to AQS at all?
    L 'FindAllAsync() broad enumeration starting'
    $br = AwaitOp ([Windows.Devices.Enumeration.DeviceInformation]::FindAllAsync()) ([Windows.Devices.Enumeration.DeviceInformationCollection]) 30000
    if ($br.TimedOut) { L 'broad FindAllAsync TIMED OUT after 30s' }
    elseif ($br.Faulted) { L ("broad FindAllAsync FAULTED: " + $br.Error) }
    else {
        $all = $br.Result
        L ("broad count=" + $all.Count)
        $vhf = @($all | Where-Object { $_.Id -match 'VHF|ATK' })
        L ("broad VHF/ATK matches=" + $vhf.Count)
        foreach ($d in $vhf) {
            L ("  id=" + $d.Id)
            L ("  name=" + $d.Name + " isEnabled=" + $d.IsEnabled + " isPresent=" + $d.IsPresent)
        }
    }
    L 'probe finished normally'
} catch {
    L ("EXCEPTION: " + $_.Exception.ToString())
}
L 'probe exit'