$out = 'D:\lab\m2-hidcaps.txt'
"=== $(Get-Date -Format o) ===" | Out-File $out -Encoding UTF8
function L($m) { $m | Out-File $out -Append -Encoding UTF8 }

$pw = ConvertTo-SecureString 'Passw0rd!' -AsPlainText -Force
$cred = New-Object System.Management.Automation.PSCredential('User', $pw)

try {
    $s = New-PSSession -VMName ATKLampLab25H2 -Credential $cred -ErrorAction Stop
    Invoke-Command -Session $s -ScriptBlock {
        Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class HidCap {
    [StructLayout(LayoutKind.Sequential)]
    public struct HIDP_CAPS {
        public ushort Usage;
        public ushort UsagePage;
        public ushort InputReportByteLength;
        public ushort OutputReportByteLength;
        public ushort FeatureReportByteLength;
        [MarshalAs(UnmanagedType.ByValArray, SizeConst = 17)]
        public ushort[] Reserved;
        public ushort NumberLinkCollectionNodes;
        public ushort NumberInputButtonCaps;
        public ushort NumberInputValueCaps;
        public ushort NumberInputDataIndices;
        public ushort NumberOutputButtonCaps;
        public ushort NumberOutputValueCaps;
        public ushort NumberOutputDataIndices;
        public ushort NumberFeatureButtonCaps;
        public ushort NumberFeatureValueCaps;
        public ushort NumberFeatureDataIndices;
    }
    [DllImport("hid.dll")] public static extern bool HidD_GetPreparsedData(IntPtr h, out IntPtr ppd);
    [DllImport("hid.dll")] public static extern bool HidD_FreePreparsedData(IntPtr ppd);
    [DllImport("hid.dll")] public static extern int HidP_GetCaps(IntPtr ppd, ref HIDP_CAPS caps);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern IntPtr CreateFile(string name, uint access, uint share, IntPtr sec, uint disp, uint flags, IntPtr tmpl);
    [DllImport("kernel32.dll")] public static extern bool CloseHandle(IntPtr h);
}
"@

        $paths = @(
            '\\?\HID#HID_DEVICE_SYSTEM_VHF&Col01#2&f49912d&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}',
            '\\?\HID#HID_DEVICE_SYSTEM_VHF&Col02#2&f49912d&0&0001#{4d1e55b2-f16f-11cf-88cb-001111000030}'
        )
        # also discover the real interface paths
        $real = Get-PnpDevice -ErrorAction SilentlyContinue |
            Where-Object { $_.InstanceId -like 'HID\HID_DEVICE_SYSTEM_VHF*' } |
            ForEach-Object { $_.InstanceId }

        '--- instances ---'
        $real | ForEach-Object { $_ }

        foreach ($p in $paths) {
            $h = [HidCap]::CreateFile($p, 0, 3, [IntPtr]::Zero, 3, 0, [IntPtr]::Zero)
            if ($h -eq [IntPtr](-1)) {
                "OPEN FAILED [err=$([Runtime.InteropServices.Marshal]::GetLastWin32Error())] $p"
                continue
            }
            $ppd = [IntPtr]::Zero
            if ([HidCap]::HidD_GetPreparsedData($h, [ref]$ppd)) {
                $caps = New-Object HidCap+HIDP_CAPS
                $r = [HidCap]::HidP_GetCaps($ppd, [ref]$caps)
                "PATH $p"
                "  HidP_GetCaps=$r UsagePage=0x$($caps.UsagePage.ToString('X4')) Usage=0x$($caps.Usage.ToString('X4'))"
                "  InputLen=$($caps.InputReportByteLength) OutputLen=$($caps.OutputReportByteLength) FeatureLen=$($caps.FeatureReportByteLength)"
                "  LinkCollections=$($caps.NumberLinkCollectionNodes) FeatureValueCaps=$($caps.NumberFeatureValueCaps) FeatureButtonCaps=$($caps.NumberFeatureButtonCaps)"
                [HidCap]::HidD_FreePreparsedData($ppd) | Out-Null
            } else {
                "  HidD_GetPreparsedData failed err=$([Runtime.InteropServices.Marshal]::GetLastWin32Error())"
            }
            [HidCap]::CloseHandle($h) | Out-Null
        }
    } | ForEach-Object { L $_ }
    Remove-PSSession $s
} catch { L "EXCEPTION: $($_.Exception.Message)" }
L 'DONE'
