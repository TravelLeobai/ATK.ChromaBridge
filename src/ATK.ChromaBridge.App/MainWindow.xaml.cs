using Microsoft.UI;
using Microsoft.UI.Composition.SystemBackdrops;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Graphics;
using WinRT.Interop;

namespace ATK.ChromaBridge.App;

public sealed partial class MainWindow : Window
{
    /// <summary>The Win32-side window object, so the app can hide and re-show it.</summary>
    public AppWindow WindowApp { get; }

    public MainWindow()
    {
        InitializeComponent();

        Title = "ATK ChromaBridge";
        ExtendsContentIntoTitleBar = true;
        SetTitleBar(TitleBarGrid);

        WindowApp = GetAppWindow();
        TryApplyMica();
        ResizeToReasonableDefault();
        CancelCloseWhenResident();
        Navigate("overview");

        Nav.SelectedItem = Nav.MenuItems[0];

        // The simulated-device badge is bound to the service, not set once: the
        // user can switch backends while the window is open.
        App.Bridge.PropertyChanged += (_, args) =>
        {
            if (args.PropertyName == nameof(BridgeService.SimulatedDevice))
            {
                SimulatedBadge.IsOpen = App.Bridge.SimulatedDevice;
            }
        };
    }

    /// <summary>
    /// Mica when the system offers it, acrylic when it does not, and a plain
    /// brush on the builds that offer neither.
    /// </summary>
    private void TryApplyMica()
    {
        if (!MicaController.IsSupported())
        {
            if (DesktopAcrylicController.IsSupported())
            {
                SystemBackdrop = new DesktopAcrylicBackdrop();
            }
            return;
        }

        SystemBackdrop = new MicaBackdrop { Kind = MicaKind.BaseAlt };
    }

    private AppWindow GetAppWindow()
    {
        var handle = WindowNative.GetWindowHandle(this);
        var id = Win32Interop.GetWindowIdFromWindow(handle);
        return AppWindow.GetFromWindowId(id);
    }

    private void ResizeToReasonableDefault()
    {
        // 1180x820 is the smallest size at which the keyboard preview and the
        // metric cards still fit without a scroll bar on a 1280x800 display.
        WindowApp.Resize(new SizeInt32(1180, 820));

        if (WindowApp.Presenter is OverlappedPresenter presenter)
        {
            presenter.SetBorderAndTitleBar(true, false);
        }
    }

    /// <summary>
    /// Closing the window hides it while the bridge is meant to stay resident.
    /// </summary>
    /// <remarks>
    /// The lighting runs in the host process, so a closed window is not an
    /// instruction to stop lighting. The tray icon and the host outlive this
    /// window; "Quit" is the way to actually stop.
    /// </remarks>
    private void CancelCloseWhenResident()
    {
        WindowApp.Closing += (_, args) =>
        {
            if (!App.KeepRunningInTray)
            {
                return;
            }
            args.Cancel = true;
            WindowApp.Hide();
            AppLog.Write("main window hidden; the bridge keeps running");
        };
    }

    private void Nav_SelectionChanged(NavigationView sender, NavigationViewSelectionChangedEventArgs args)
    {
        if (args.IsSettingsSelected)
        {
            Navigate("settings");
            return;
        }
        if (args.SelectedItem is NavigationViewItem item && item.Tag is string tag)
        {
            Navigate(tag);
        }
    }

    private void Navigate(string tag)
    {
        var type = tag switch
        {
            "device" => typeof(Pages.DevicePage),
            "chroma" => typeof(Pages.ChromaAccessPage),
            "lighting" => typeof(Pages.LightingPage),
            "screen" => typeof(Pages.ScreenPage),
            "logs" => typeof(Pages.LogsPage),
            "diagnostics" => typeof(Pages.DiagnosticsPage),
            "settings" => typeof(Pages.SettingsPage),
            _ => typeof(Pages.OverviewPage),
        };

        if (ContentFrame.CurrentSourcePageType != type)
        {
            ContentFrame.Navigate(type);
        }
    }
}
