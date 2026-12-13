using System.ComponentModel;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace ATK.ChromaBridge.App.Pages;

/// <summary>
/// Everything the bridge would need before Chroma Studio could see it, and an
/// honest account of how much of that is actually true.
/// </summary>
/// <remarks>
/// No control on this page decides anything on its own. A switch is enabled only
/// when the host said the virtual device is ready, the topology selector writes
/// only after a dialog, and every row that the host did not report reads
/// "unknown" rather than a plausible default.
/// </remarks>
public sealed partial class ChromaAccessPage : Page
{
    private BridgeService Service => App.Bridge;

    /// <summary>True while the page is writing service values into controls.</summary>
    /// <remarks>
    /// Without it, restoring the selection after a cancelled dialog would be
    /// read as a fresh user choice and pop the warning again.
    /// </remarks>
    private bool _syncing;

    /// <summary>The topology the page last wrote into the radio buttons.</summary>
    /// <remarks>
    /// <c>RadioButtons</c> raises SelectionChanged after the layout pass, so the
    /// <see cref="_syncing"/> flag is already back to false by the time a
    /// programmatic selection arrives. Comparing against this tag is what keeps
    /// "the page loaded and showed what the host says" from looking like "the
    /// user asked to change the device identity", which would pop the warning
    /// dialog on every visit.
    /// </remarks>
    private string _syncedTag = string.Empty;

    public ChromaAccessPage()
    {
        InitializeComponent();
        Loaded += OnLoaded;
        Unloaded += OnUnloaded;
    }

    private async void OnLoaded(object sender, RoutedEventArgs e)
    {
        Service.PropertyChanged += OnServiceChanged;
        SyncFromService();
        UpdateAccessBar();
        await Service.RefreshChromaAccessAsync();
    }

    private void OnUnloaded(object sender, RoutedEventArgs e)
    {
        Service.PropertyChanged -= OnServiceChanged;
    }

    private void OnServiceChanged(object? sender, PropertyChangedEventArgs e)
    {
        // The service raises these from the dispatcher timer, i.e. on the UI
        // thread, so touching controls here is safe.
        SyncFromService();

        if (e.PropertyName == nameof(BridgeService.AccessNotice))
        {
            UpdateAccessBar();
        }
    }

    private void SyncFromService()
    {
        _syncing = true;
        try
        {
            VirtualSwitch.IsOn = Service.VirtualDeviceOn;

            if (Service.HostReachable)
            {
                HostBar.IsOpen = false;
            }
            else
            {
                HostBar.IsOpen = true;
            }

            TopologyChoice.IsEnabled = Service.HostReachable;
            ApplyTopologySelection();
        }
        finally
        {
            _syncing = false;
        }
    }

    private void ApplyTopologySelection()
    {
        string tag = Service.TopologyTag;
        RadioButton? match = null;

        if (!string.IsNullOrEmpty(tag))
        {
            foreach (var item in TopologyChoice.Items)
            {
                if (item is RadioButton button &&
                    string.Equals(button.Tag as string, tag, StringComparison.OrdinalIgnoreCase))
                {
                    match = button;
                    break;
                }
            }
        }

        _syncedTag = match?.Tag as string ?? string.Empty;

        // null clears the selection: the host has not said which topology is in
        // force, and pre-selecting one would be a lie about the device.
        TopologyChoice.SelectedItem = match;
    }

    private void UpdateAccessBar()
    {
        if (string.IsNullOrWhiteSpace(Service.AccessNotice))
        {
            AccessBar.IsOpen = false;
            AccessBar.Message = string.Empty;
            return;
        }

        AccessBar.Message = Service.AccessNotice;
        AccessBar.IsOpen = true;
    }

    private async void Virtual_Toggled(object sender, RoutedEventArgs e)
    {
        if (_syncing)
        {
            return;
        }

        bool wanted = VirtualSwitch.IsOn;
        string? error = await Service.SetVirtualDeviceAsync(wanted);

        if (error is null)
        {
            Show(
                wanted
                    ? "已请求后台通告虚拟设备。Studio 是否识别到，需要实际看一眼。"
                    : "已请求后台撤回虚拟设备。",
                InfoBarSeverity.Success);
        }
        else
        {
            Show(error, InfoBarSeverity.Error);
        }

        // The switch follows the host, not the click: if the host refused, the
        // control has to go back to what is actually true.
        SyncFromService();
    }

    private async void Topology_Changed(object sender, SelectionChangedEventArgs e)
    {
        if (_syncing)
        {
            return;
        }

        if (TopologyChoice.SelectedItem is not RadioButton { Tag: string tag } chosen)
        {
            return;
        }

        if (string.Equals(tag, _syncedTag, StringComparison.OrdinalIgnoreCase))
        {
            // This is the page showing what the host already reports, not a
            // choice. Nothing to confirm and nothing to write.
            return;
        }

        var dialog = new ContentDialog
        {
            XamlRoot = XamlRoot,
            Title = "切换拓扑会重新识别设备 / Studio will re-enumerate this device",
            Content =
                "新的报告描述符会让 Chroma Studio 把这台设备当成一个新设备：" +
                "已保存的灯光效果不会自动跟过去，需要重新指认一次。\n\n" +
                "只有在确实需要 126 LED 独立控制时才选「126 LED 实验」。\n\n" +
                "The new report descriptor changes the device's identity to Studio; " +
                "existing effects have to be re-assigned.",
            PrimaryButtonText = "继续切换 / Switch",
            CloseButtonText = "取消 / Cancel",
            DefaultButton = ContentDialogButton.Close,
        };

        ContentDialogResult result;
        try
        {
            result = await dialog.ShowAsync();
        }
        catch (Exception error)
        {
            AppLog.Write("the topology dialog could not be shown", error);
            Show($"无法弹出确认对话框：{error.Message}", InfoBarSeverity.Error);
            RestoreTopologySelection();
            return;
        }

        if (result != ContentDialogResult.Primary)
        {
            // Put the selection back to what the host actually has.
            RestoreTopologySelection();
            return;
        }

        string? error2 = await Service.SetTopologyAsync(tag);
        if (error2 is null)
        {
            Show($"拓扑已改为 {chosen.Content}。Studio 需要重新识别。", InfoBarSeverity.Success);
        }
        else
        {
            Show(error2, InfoBarSeverity.Error);
        }

        RestoreTopologySelection();
    }

    /// <summary>Put the radio buttons back to the topology the host reports.</summary>
    private void RestoreTopologySelection()
    {
        _syncing = true;
        try
        {
            ApplyTopologySelection();
        }
        finally
        {
            _syncing = false;
        }
    }

    private async void Refresh_Click(object sender, RoutedEventArgs e)
    {
        await Service.RefreshChromaAccessAsync();
        ActionNote.Text = $"已重新读取（{DateTime.Now:HH:mm:ss}）。";
    }

    private async void Reconnect_Click(object sender, RoutedEventArgs e)
    {
        await Service.ReconnectAsync();
        Show("已请求后台重新打开设备并重读状态。", InfoBarSeverity.Success);
    }

    private async void OpenDynamicLighting_Click(object sender, RoutedEventArgs e)
    {
        string? error = await ShellLauncher.OpenDynamicLightingAsync();
        if (error is null)
        {
            // An ms-settings page this Windows build does not know is ignored
            // silently and Settings opens its home page instead, so "no error"
            // is not the same as "you are looking at Dynamic Lighting".
            ActionNote.Text =
                "已请求打开设置。若本机没有「动态照明」这一页，会停在设置首页——" +
                "手动路径：设置 → 个性化 → 动态照明。";
        }
        else
        {
            ActionNote.Text = error;
        }
    }

    private void OpenChromaApp_Click(object sender, RoutedEventArgs e)
    {
        string? error = ShellLauncher.OpenChromaApp();
        ActionNote.Text = error ?? "已请求启动 Razer 应用。";
    }

    private void Show(string message, InfoBarSeverity severity)
    {
        StatusBar.Message = message;
        StatusBar.Severity = severity;
        StatusBar.IsOpen = true;
    }
}
