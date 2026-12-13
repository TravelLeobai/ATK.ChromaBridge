using ATK.ChromaBridge.Contracts;
using Microsoft.UI;
using Microsoft.UI.Composition.SystemBackdrops;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Graphics;
using WinRT.Interop;

namespace ATK.ChromaBridge.App;

/// <summary>
/// The panel the tray icon opens.
/// </summary>
/// <remarks>
/// A small borderless window rather than a Win32 menu, so the controls are real
/// WinUI: a toggle that actually writes the Run key, live device state from the
/// host, and the tail of the host log.
///
/// One instance, hidden and re-shown. A WinUI <see cref="Window"/> cannot be
/// reopened after it closes, so closing is reserved for application shutdown.
/// </remarks>
public sealed partial class TrayFlyout : Window
{
    /// <summary>Designed size in device-independent pixels.</summary>
    private const int Width = 372;
    private const int Height = 452;

    private readonly BridgeService _service = App.Bridge;
    private readonly DispatcherTimer _timer;
    private bool _positioned;
    private bool _suppressToggle;
    private bool _hasBeenActive;
    private ulong _logCursor;

    public TrayFlyout()
    {
        InitializeComponent();

        Title = "ATK ChromaBridge";
        ExtendsContentIntoTitleBar = false;

        if (DesktopAcrylicController.IsSupported())
        {
            SystemBackdrop = new DesktopAcrylicBackdrop();
        }

        var appWindow = GetAppWindow();
        if (appWindow.Presenter is OverlappedPresenter presenter)
        {
            // No chrome at all: this is a panel, not a window.
            presenter.SetBorderAndTitleBar(false, false);
            presenter.IsResizable = false;
            presenter.IsMaximizable = false;
            presenter.IsMinimizable = false;
            presenter.IsAlwaysOnTop = true;
        }

        Activated += OnActivated;

        _timer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(700) };
        _timer.Tick += async (_, _) => await RefreshAsync();

        // Subscribed only after the field exists: a handler registered before
        // the timer is constructed would fire into a null field if the window
        // closed during construction. The compiler caught the ordering; the fix
        // is the ordering, not the warning.
        Closed += (_, _) => _timer.Stop();

        _ = FirstRefreshAsync();
    }

    private AppWindow GetAppWindow()
    {
        var handle = WindowNative.GetWindowHandle(this);
        var id = Win32Interop.GetWindowIdFromWindow(handle);
        return AppWindow.GetFromWindowId(id);
    }

    /// <summary>
    /// Bring the panel up next to the tray, or hide it if it is already up.
    /// </summary>
    public void ShowPanel()
    {
        var appWindow = GetAppWindow();

        if (appWindow.IsVisible)
        {
            // A second click on the tray icon should feel like a toggle.
            appWindow.Hide();
            return;
        }

        appWindow.Show();

        // Re-positioned on every show, and again once the XAML has loaded: a
        // brand-new window reports 96 dpi until it is on a monitor, so a single
        // early measurement puts the panel in the wrong place at 150% scaling.
        PositionNearTray(appWindow);
        DispatcherQueue.TryEnqueue(() => PositionNearTray(appWindow));
        _positioned = true;

        Activate();

        // Activate() alone does not raise the window when the process was just
        // launched from the tray: Windows gives the foreground to whoever asked
        // for it, and a spawned process does not count. Without this the panel
        // appears behind the window the user was already looking at.
        BringToFront();

        _hasBeenActive = false;
        _ = FirstRefreshAsync();
    }

    private void PositionNearTray(AppWindow appWindow)
    {
        var area = DisplayArea.GetFromWindowId(appWindow.Id, DisplayAreaFallback.Primary);
        var work = area.WorkArea;

        // MoveAndResize speaks physical pixels while the XAML is laid out in
        // device-independent ones. Without this the panel is 372 physical pixels
        // wide, which at 150% scaling clips the right-hand column.
        double scale = GetScale();
        int width = (int)Math.Round(Width * scale);
        int height = (int)Math.Round(Height * scale);
        int margin = (int)Math.Round(12 * scale);

        // Bottom-right, just above where the clock sits.
        int x = work.X + work.Width - width - margin;
        int y = work.Y + work.Height - height - margin;
        appWindow.MoveAndResize(new RectInt32(x, y, width, height));
    }

    [System.Runtime.InteropServices.DllImport("user32.dll")]
    private static extern uint GetDpiForWindow(IntPtr hWnd);

    private double GetScale()
    {
        try
        {
            uint dpi = GetDpiForWindow(WindowNative.GetWindowHandle(this));
            if (dpi >= 96)
            {
                return dpi / 96.0;
            }
        }
        catch (Exception error)
        {
            AppLog.Write("could not read the window DPI", error);
        }

        // Fall back to what XAML believes, which is correct even when the
        // user32 answer is unavailable.
        double rasterization = RootGrid.XamlRoot?.RasterizationScale ?? 1.0;
        return rasterization > 0.1 ? rasterization : 1.0;
    }

    private void OnActivated(object sender, WindowActivatedEventArgs args)
    {
        switch (args.WindowActivationState)
        {
            case WindowActivationState.CodeActivated:
            case WindowActivationState.PointerActivated:
                _hasBeenActive = true;
                break;

            case WindowActivationState.Deactivated when _positioned && _hasBeenActive:
                // Clicking anywhere else dismisses it, the way a tray panel
                // should. Guarded by _hasBeenActive so a window that never got
                // focus is not hidden before the user has seen it.
                GetAppWindow().Hide();
                _hasBeenActive = false;
                break;
        }
    }

    [System.Runtime.InteropServices.DllImport("user32.dll")]
    [return: System.Runtime.InteropServices.MarshalAs(System.Runtime.InteropServices.UnmanagedType.Bool)]
    private static extern bool SetForegroundWindow(IntPtr hWnd);

    private void BringToFront()
    {
        var handle = WindowNative.GetWindowHandle(this);
        if (!SetForegroundWindow(handle))
        {
            AppLog.Write("SetForegroundWindow was refused; the panel may open behind other windows");
        }
    }

    private async Task FirstRefreshAsync()
    {
        if (!_service.IsConnected)
        {
            await _service.EnsureConnectedAsync();
        }
        await RefreshAsync();
        _timer.Start();
    }

    private async Task RefreshAsync()
    {
        var status = await _service.StatusWithStatsAsync();
        if (status?.Status is not { } bridge)
        {
            StatusDot.Fill = new SolidColorBrush(Colors.IndianRed);
            DeviceText.Text = "后台未运行";
            DeviceSubText.Text = _service.Client.LastError ?? "ATK.ChromaBridge host is not reachable";
            ConnectionText.Text = "未连接";
            SourceText.Text = "—";
            RateText.Text = "—";
            return;
        }

        bool live = bridge.Connected || bridge.Session is not null;
        StatusDot.Fill = new SolidColorBrush(live ? Colors.MediumSeaGreen : Colors.Goldenrod);

        // The host appends " (simulated)" for the mock model; the panel already
        // says so on the subtitle line, and the suffix pushes the name out of
        // the column.
        // Nullable on purpose in the contract: a host that has not selected a
        // device yet has no name to send, and the panel says so instead of
        // dereferencing nothing.
        string deviceName = bridge.DeviceName is { Length: > 0 } name ? name : "（后台未上报设备名）";
        DeviceText.Text = deviceName.Replace(" (simulated)", string.Empty, StringComparison.OrdinalIgnoreCase);
        DeviceSubText.Text = string.Join(
            " · ",
            new[]
            {
                bridge.Simulated ? "模拟设备" : "实机",
                bridge.Session?.Firmware is { } firmware ? $"固件 {firmware}" : "固件未读",
            });

        ConnectionText.Text = live
            ? (bridge.Simulated ? "已连接（模拟）" : "已连接")
            : "未连接";
        SourceText.Text = bridge.Source is { } source
            ? $"{source.Name}{(source.Available ? string.Empty : "（不可用）")}"
            : "—";
        // The skipped-LED count is the honest number: the protocol writes one LED
        // per report, so with an animated source most LEDs wait for later
        // frames. Showing it beats letting the keyboard look "half lit".
        RateText.Text = bridge.Metrics is { } metrics
            ? $"{metrics.Fps:0.0} FPS（上限 {bridge.Scheduler?.EffectiveHz ?? 0} Hz）"
            : "—（后台未上报帧率）";

        if (AutostartSwitch.IsOn != bridge.Autostart)
        {
            _suppressToggle = true;
            AutostartSwitch.IsOn = bridge.Autostart;
            _suppressToggle = false;
        }
        AutostartDetail.Text = bridge.Autostart
            ? "已写入 HKCU Run 项，登录后自动启动后台"
            : "未设置开机启动";

        PauseButton.Content = _service.Paused ? "继续" : "暂停";

        var logs = await _service.Client.LogsAsync(_logCursor);
        if (logs is not null && logs.Entries.Count > 0)
        {
            _logCursor = logs.Next;
            // Newest last, as a log should read.
            LogText.Text = string.Join(
                Environment.NewLine,
                logs.Entries.TakeLast(6).Select(entry => $"{entry.Timestamp} {entry.Level,-5} {Trim(entry.Message, 64)}"));
            _service.AppendLogs(logs.Entries);
        }
        else if (string.IsNullOrEmpty(LogText.Text))
        {
            LogText.Text = "暂无日志。";
        }
    }

    private static string Trim(string text, int limit) =>
        text.Length <= limit ? text : text[..limit] + "…";

    private async void Autostart_Toggled(object sender, RoutedEventArgs e)
    {
        if (_suppressToggle)
        {
            return;
        }

        var result = await _service.SetAutostartAsync(AutostartSwitch.IsOn);
        AutostartDetail.Text = result is null
            ? "无法修改：后台未响应"
            : result.Detail;
        AppLog.Write($"autostart -> {AutostartSwitch.IsOn}: {result?.Detail}");
    }

    private async void Pause_Click(object sender, RoutedEventArgs e)
    {
        await _service.TogglePauseAsync();
        PauseButton.Content = _service.Paused ? "继续" : "暂停";
    }

    private void Open_Click(object sender, RoutedEventArgs e)
    {
        GetAppWindow().Hide();
        App.ShowMainWindow();
    }

    private async void Quit_Click(object sender, RoutedEventArgs e)
    {
        await _service.ShutdownHostAsync();
        Application.Current.Exit();
    }
}
