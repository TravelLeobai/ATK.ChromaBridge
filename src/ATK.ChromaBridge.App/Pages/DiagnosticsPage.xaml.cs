using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using System.Globalization;
using System.Text;
using Windows.ApplicationModel.DataTransfer;

namespace ATK.ChromaBridge.App.Pages;

public sealed partial class DiagnosticsPage : Page
{
    private BridgeService Service => App.Bridge;

    public DiagnosticsPage()
    {
        InitializeComponent();
        Loaded += async (_, _) => await RefreshAsync();
    }

    private async Task RefreshAsync()
    {
        await Service.RefreshStatusAsync();

        var status = await Service.Client.StatusWithStatsAsync();
        if (status?.Status?.Scheduler is { } scheduler)
        {
            SchedulerText.Text =
                $"target {scheduler.TargetHz} Hz · effective {scheduler.EffectiveHz} Hz · " +
                $"due {scheduler.FramesDue} · written {scheduler.FramesWritten} · " +
                $"over budget {scheduler.FramesDropped} · write cost {scheduler.WriteCostUs:0} µs";
        }

        if (status?.Status?.Metrics is { } metrics)
        {
            TimingText.Text =
                $"source {metrics.SourceMs:0.000} ms · map {metrics.MapMs:0.000} ms · " +
                $"colour {metrics.ProcessMs:0.000} ms · write {metrics.WriteMs:0.000} ms\n" +
                $"P95 {metrics.LatencyP95Ms:0.00} ms · {metrics.Fps:0.0} FPS · " +
                $"{metrics.LedsWritten} LED writes · {metrics.WriteErrors} write errors";
        }
    }

    private async void Refresh_Click(object sender, RoutedEventArgs e)
    {
        await RefreshAsync();
        Show("已刷新。", InfoBarSeverity.Informational);
    }

    private async void Export_Click(object sender, RoutedEventArgs e)
    {
        string? diagnostics = await Service.DiagnosticsAsync();
        if (string.IsNullOrEmpty(diagnostics))
        {
            Show("无法获取诊断报告。", InfoBarSeverity.Error);
            return;
        }

        try
        {
            string directory = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "ATK.ChromaBridge",
                "exports");
            Directory.CreateDirectory(directory);
            string path = Path.Combine(directory, $"diagnostics-{DateTime.Now:yyyyMMdd-HHmmss}.json");
            await File.WriteAllTextAsync(path, diagnostics, Encoding.UTF8);
            ExportPathText.Text = $"已写入 {path}";
            Show("诊断报告已导出。", InfoBarSeverity.Success);
        }
        catch (Exception error)
        {
            Show($"导出失败：{error.Message}", InfoBarSeverity.Error);
        }
    }

    private void Copy_Click(object sender, RoutedEventArgs e)
    {
        var package = new DataPackage();
        package.SetText(Service.ActivityLog);
        Clipboard.SetContent(package);
        Show("活动日志已复制。", InfoBarSeverity.Informational);
    }

    private async void Release_Click(object sender, RoutedEventArgs e)
    {
        await Service.ReleaseAsync();
        await RefreshAsync();
        Show(Service.LastError ?? "已请求释放灯效控制权。", 
            string.IsNullOrEmpty(Service.LastError) ? InfoBarSeverity.Success : InfoBarSeverity.Error);
    }

    private async void Fault_Click(object sender, RoutedEventArgs e)
    {
        await Service.FaultInjectionAsync(1500);
        Show("已模拟断开并重连（仅模拟设备有效）。", InfoBarSeverity.Warning);
    }

    private void Show(string message, InfoBarSeverity severity)
    {
        StatusBar.Message = message;
        StatusBar.Severity = severity;
        StatusBar.IsOpen = true;
    }
}
