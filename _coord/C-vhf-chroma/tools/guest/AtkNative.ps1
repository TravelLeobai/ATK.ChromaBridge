# Guest-side native probe helpers for the ATK virtual LampArray driver.
# C# 5 syntax only: Windows PowerShell 5.1 Add-Type compiles with the old CodeDom provider.
# Read/write scope: ONLY the project's own virtual device interfaces. No real keyboard HID.

if (-not ('AtkNative' -as [type])) {
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class AtkNative
{
    [StructLayout(LayoutKind.Sequential)]
    public struct SP_DEVICE_INTERFACE_DATA
    {
        public uint cbSize;
        public Guid InterfaceClassGuid;
        public uint Flags;
        public UIntPtr Reserved;
    }

    [DllImport("setupapi.dll", SetLastError = true)]
    public static extern IntPtr SetupDiGetClassDevs(ref Guid classGuid, IntPtr enumerator, IntPtr hwndParent, uint flags);

    [DllImport("setupapi.dll", SetLastError = true)]
    public static extern bool SetupDiEnumDeviceInterfaces(IntPtr devInfo, IntPtr devInfoData, ref Guid interfaceClassGuid, uint memberIndex, ref SP_DEVICE_INTERFACE_DATA data);

    [DllImport("setupapi.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    public static extern bool SetupDiGetDeviceInterfaceDetail(IntPtr devInfo, ref SP_DEVICE_INTERFACE_DATA data, IntPtr detail, uint detailSize, out uint required, IntPtr devInfoData);

    [DllImport("setupapi.dll")]
    public static extern bool SetupDiDestroyDeviceInfoList(IntPtr devInfo);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern IntPtr CreateFile(string name, uint access, uint share, IntPtr sec, uint disp, uint flags, IntPtr tmpl);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool DeviceIoControl(IntPtr h, uint code, byte[] inBuf, uint inLen, byte[] outBuf, uint outLen, out uint returned, IntPtr ov);

    [DllImport("kernel32.dll")]
    public static extern bool CloseHandle(IntPtr h);

    [DllImport("hid.dll", SetLastError = true)]
    public static extern bool HidD_GetFeature(IntPtr h, byte[] buf, int len);

    [DllImport("hid.dll", SetLastError = true)]
    public static extern bool HidD_SetFeature(IntPtr h, byte[] buf, int len);

    [DllImport("hid.dll")]
    public static extern void HidD_GetHidGuid(out Guid g);

    // DIGCF_PRESENT | DIGCF_DEVICEINTERFACE. Guest PowerShell is 64-bit, so
    // SP_DEVICE_INTERFACE_DETAIL_DATA.cbSize is 8.
    // 2026-12-16: add diagnostic fields — the previous run returned 0 paths for both the custom
    // interface GUID and the HID GUID right after a redeploy, so surface the Win32 error.
    public static int LastEnumError = 0;
    public static string EnumDiag = "";
    public static string[] EnumInterfaces(Guid g)
    {
        var list = new List<string>();
        LastEnumError = 0; EnumDiag = "";
        IntPtr set = SetupDiGetClassDevs(ref g, IntPtr.Zero, IntPtr.Zero, 0x12);
        if (set == (IntPtr)(-1)) { LastEnumError = Marshal.GetLastWin32Error(); EnumDiag = "SetupDiGetClassDevs=-1 err=" + LastEnumError; return new string[0]; }
        try
        {
            uint i = 0;
            while (true)
            {
                var d = new SP_DEVICE_INTERFACE_DATA();
                d.cbSize = (uint)Marshal.SizeOf(typeof(SP_DEVICE_INTERFACE_DATA));
                if (!SetupDiEnumDeviceInterfaces(set, IntPtr.Zero, ref g, i, ref d)) { LastEnumError = Marshal.GetLastWin32Error(); break; }
                uint req;
                SetupDiGetDeviceInterfaceDetail(set, ref d, IntPtr.Zero, 0, out req, IntPtr.Zero);
                if (req == 0) { i++; continue; }
                IntPtr buf = Marshal.AllocHGlobal((int)req);
                try
                {
                    Marshal.WriteInt32(buf, 8);
                    if (SetupDiGetDeviceInterfaceDetail(set, ref d, buf, req, out req, IntPtr.Zero))
                        list.Add(Marshal.PtrToStringUni((IntPtr)(buf.ToInt64() + 4)));
                }
                finally { Marshal.FreeHGlobal(buf); }
                i++;
            }
        }
        finally { SetupDiDestroyDeviceInfoList(set); }
        EnumDiag = "count=" + list.Count + " lastErr=" + LastEnumError + " cbSize=" + Marshal.SizeOf(typeof(SP_DEVICE_INTERFACE_DATA));
        return list.ToArray();
    }

    public static string[] HidInterfaces()
    {
        Guid g;
        HidD_GetHidGuid(out g);
        return EnumInterfaces(g);
    }

    public static string Ioctl(string path, uint code, uint outLen)
    {
        IntPtr h = CreateFile(path, 0xC0000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
        if (h == (IntPtr)(-1)) return "CreateFile err=" + Marshal.GetLastWin32Error();
        try
        {
            byte[] outBuf = new byte[outLen];
            uint ret;
            bool ok = DeviceIoControl(h, code, null, 0, outBuf, outLen, out ret, IntPtr.Zero);
            int err = Marshal.GetLastWin32Error();
            var sb = new StringBuilder();
            sb.Append("ok=").Append(ok).Append(" err=").Append(err).Append(" returned=").Append(ret);
            if (ok && ret > 0)
            {
                sb.Append(" u32=[");
                for (int k = 0; k + 4 <= ret && k < 80; k += 4)
                {
                    if (k > 0) sb.Append(",");
                    sb.Append(BitConverter.ToUInt32(outBuf, k));
                }
                sb.Append("]");
            }
            return sb.ToString();
        }
        finally { CloseHandle(h); }
    }

    // GET_DIAGNOSTICS = CTL_CODE(FILE_DEVICE_UNKNOWN, 0x806, METHOD_BUFFERED, FILE_READ_ACCESS)
    public static string Diag(string path)
    {
        IntPtr h = CreateFile(path, 0xC0000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
        if (h == (IntPtr)(-1)) return "CreateFile err=" + Marshal.GetLastWin32Error();
        try
        {
            byte[] b = new byte[40];
            uint ret;
            bool ok = DeviceIoControl(h, 0x226018, null, 0, b, 40, out ret, IntPtr.Zero);
            int err = Marshal.GetLastWin32Error();
            if (!ok) return string.Format("GET_DIAGNOSTICS ok=False err={0} returned={1}", err, ret);
            if (ret < 40) return string.Format("GET_DIAGNOSTICS short read returned={0}", ret);
            return string.Format(
                "Size={0} Seq={1} GetFeature={2} SetFeature={3} WriteReport={4} LastReportId={5} LastLen={6} LastCompletion={7} VhfReturn={8} LastStage={9}",
                BitConverter.ToUInt32(b, 0), BitConverter.ToUInt32(b, 4),
                BitConverter.ToUInt32(b, 8), BitConverter.ToUInt32(b, 12),
                BitConverter.ToUInt32(b, 16), BitConverter.ToUInt32(b, 20),
                BitConverter.ToUInt32(b, 24), BitConverter.ToInt32(b, 28),
                BitConverter.ToInt32(b, 32), BitConverter.ToUInt32(b, 36));
        }
        finally { CloseHandle(h); }
    }

    public static string HidGetFeature(string path, byte reportId, int len)
    {
        IntPtr h = CreateFile(path, 0xC0000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
        if (h == (IntPtr)(-1)) return "CreateFile err=" + Marshal.GetLastWin32Error();
        try
        {
            byte[] buf = new byte[len];
            buf[0] = reportId;
            bool ok = HidD_GetFeature(h, buf, len);
            int err = Marshal.GetLastWin32Error();
            string head = BitConverter.ToString(buf, 0, Math.Min(12, len));
            return string.Format("GetFeature(id={0},len={1}) ok={2} err={3} head={4}", reportId, len, ok, err, head);
        }
        finally { CloseHandle(h); }
    }

    // Full hex dump + parsed fields for the LampArray attribute reports.
    public static string HidGetFeatureFull(string path, byte reportId, int len)
    {
        IntPtr h = CreateFile(path, 0xC0000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
        if (h == (IntPtr)(-1)) return "CreateFile err=" + Marshal.GetLastWin32Error();
        try
        {
            byte[] buf = new byte[len];
            buf[0] = reportId;
            bool ok = HidD_GetFeature(h, buf, len);
            int err = Marshal.GetLastWin32Error();
            var sb = new StringBuilder();
            sb.AppendFormat("GetFeature(id={0},len={1}) ok={2} err={3}", reportId, len, ok, err);
            sb.Append(" hex=").Append(BitConverter.ToString(buf, 0, Math.Min(32, len)));
            if (ok && reportId == 1 && len >= 23)
            {
                sb.AppendFormat(" | LampCount={0} W={1} H={2} D={3} Kind={4} MinUpdateUs={5}",
                    BitConverter.ToUInt16(buf, 1), BitConverter.ToUInt32(buf, 3),
                    BitConverter.ToUInt32(buf, 7), BitConverter.ToUInt32(buf, 11),
                    BitConverter.ToUInt32(buf, 15), BitConverter.ToUInt32(buf, 19));
            }
            if (ok && reportId == 3 && len >= 29)
            {
                sb.AppendFormat(" | LampId={0} X={1} Y={2} Z={3} LatencyUs={4} Purposes=0x{5:X} R={6} G={7} B={8} I={9} Prog={10} Bind={11}",
                    BitConverter.ToUInt16(buf, 1), BitConverter.ToInt32(buf, 3),
                    BitConverter.ToInt32(buf, 7), BitConverter.ToInt32(buf, 11),
                    BitConverter.ToUInt32(buf, 15), BitConverter.ToUInt32(buf, 19),
                    buf[23], buf[24], buf[25], buf[26], buf[27], buf[28]);
            }
            return sb.ToString();
        }
        finally { CloseHandle(h); }
    }

    public static string HidSetFeature(string path, byte[] buf)
    {
        IntPtr h = CreateFile(path, 0xC0000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
        if (h == (IntPtr)(-1)) return "CreateFile err=" + Marshal.GetLastWin32Error();
        try
        {
            bool ok = HidD_SetFeature(h, buf, buf.Length);
            int err = Marshal.GetLastWin32Error();
            return string.Format("SetFeature(id={0},len={1}) ok={2} err={3}", buf[0], buf.Length, ok, err);
        }
        finally { CloseHandle(h); }
    }
}
'@
}

function Get-AtkControlPaths {
    [AtkNative]::EnumInterfaces([Guid]'8E7A1B4C-3D2F-4A5B-9C61-7F0D2E5A9B31')
}

function Get-AtkVhfHidPaths {
    [AtkNative]::HidInterfaces() | Where-Object { $_ -match 'HID_DEVICE_SYSTEM_VHF|ATK' }
}