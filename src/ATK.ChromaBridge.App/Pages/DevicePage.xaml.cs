using ATK.ChromaBridge.Contracts;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using System.Text;

namespace ATK.ChromaBridge.App.Pages;

/// <summary>One row in the device list. A plain record so x:Bind can compile against it.</summary>
public sealed class DeviceRow
{
    public required string Name { get; init; }
    public required string Detail { get; init; }
    public required string ModelId { get; init; }
    public required string Backend { get; init; }
    public string? HidPath { get; init; }
    public bool Simulated { get; init; }
    public bool MatchedByHint { get; init; }
}

public sealed partial class DevicePage : Page
{
    private BridgeService Service => App.Bridge;

    public DevicePage()
    {
        InitializeComponent();
        Loaded += async (_, _) =>
        {
            UpdateText();
            await Service.RefreshStatusAsync();
            UpdateText();
        };
    }

    private void UpdateText()
    {
        BackendText.Text = Service.SimulatedDevice
            ? "simulated — no USB traffic"
            : "hardware";
        TransportText.Text = Service.SimulatedDevice
            ? "in-process simulator, protocol-accurate"
            : "Windows HID, usage page 0xFF60 / usage 0x61";
        VerificationText.Text =
            "FUZZY63 V2 的 VID 已确认为 0x373B，但它的 USB 产品 ID 不在上游 108 个已编目 ID 中，" +
            "因此设备匹配依赖产品字符串并会在界面上标注「matched by product string」。" +
            "LED 编号、上下灯位顺序、逐键写入索引均属未验证项；在实机上完成 诊断页 的校准前，" +
            "界面不会把这些参数显示为已确认。";
    }

    private async void Scan_Click(object sender, RoutedEventArgs e)
    {
        DeviceList.Items.Clear();
        var devices = await Service.ScanAsync();
        foreach (var entry in devices)
        {
            DeviceList.Items.Add(new DeviceRow
            {
                Name = entry.Simulated ? $"{entry.Name}（模拟）" : entry.Name,
                Detail = entry.Simulated
                    ? $"{entry.ModelId} · 无 USB 流量"
                    : $"{entry.ModelId} · {entry.VendorId:x4}:{entry.ProductId:x4} · " +
                      $"{entry.ProductString ?? "?"}" +
                      (entry.MatchedByHint ? " · 按产品字符串匹配" : string.Empty),
                ModelId = entry.ModelId,
                Backend = entry.Backend,
                HidPath = entry.HidPath,
                Simulated = entry.Simulated,
                MatchedByHint = entry.MatchedByHint,
            });
        }

        if (DeviceList.Items.Count == 0)
        {
            Show("没有找到匹配的设备。请确认键盘已连接，且 ATK HUB 没有占用配置集合。", InfoBarSeverity.Warning);
        }
        else
        {
            Show($"找到 {DeviceList.Items.Count} 项。", InfoBarSeverity.Informational);
        }
    }

    private async void Use_Click(object sender, RoutedEventArgs e)
    {
        if (sender is not Button { Tag: DeviceRow row })
        {
            return;
        }

        await Service.SelectDeviceAsync(new DeviceEntry(
            row.ModelId,
            row.Name,
            row.Backend,
            row.Simulated,
            0,
            0,
            0,
            0,
            null,
            row.HidPath,
            row.MatchedByHint));

        UpdateText();
        Show($"已切换到 {row.Name}。", InfoBarSeverity.Success);
    }

    private async void Refresh_Click(object sender, RoutedEventArgs e)
    {
        await Service.RefreshDeviceStatusAsync();
        await Service.RefreshStatusAsync();
        UpdateText();
        Show("已读取设备状态。", InfoBarSeverity.Informational);
    }

    /// <summary>
    /// Write the device definition the app is showing to disk.
    /// </summary>
    /// <remarks>
    /// The UI does not own the definitions — the host and the Rust crate do — so
    /// this exports what was reported rather than pretending to edit them. The
    /// path is shown so there is no guessing about where the file went.
    /// </remarks>
    private async void Export_Click(object sender, RoutedEventArgs e)
    {
        string? diagnostics = await Service.DiagnosticsAsync();
        if (string.IsNullOrEmpty(diagnostics))
        {
            Show("无法获取设备定义。", InfoBarSeverity.Error);
            return;
        }

        try
        {
            string directory = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "ATK.ChromaBridge",
                "exports");
            Directory.CreateDirectory(directory);
            string path = Path.Combine(directory, $"device-{DateTime.Now:yyyyMMdd-HHmmss}.json");
            await File.WriteAllTextAsync(path, diagnostics, Encoding.UTF8);
            ExportText.Text = $"已导出到 {path}";
            Show("设备定义已导出。", InfoBarSeverity.Success);
        }
        catch (Exception error)
        {
            ExportText.Text = error.Message;
            Show($"导出失败：{error.Message}", InfoBarSeverity.Error);
        }
    }

    private void Show(string message, InfoBarSeverity severity)
    {
        StatusBar.Message = message;
        StatusBar.Severity = severity;
        StatusBar.IsOpen = true;
    }
}
