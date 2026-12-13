using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using System.Threading;

namespace ATK.ChromaBridge.App;

public partial class App : Application
{
    private static Mutex? _instanceMutex;
    private MainWindow? _mainWindow;
    private TrayFlyout? _flyout;
    private UiSignals? _signals;
    private DispatcherQueue? _uiQueue;

    /// <summary>
    /// The one bridge client for the process.
    /// </summary>
    /// <remarks>
    /// A single client means a single pipe connection, so the host sees exactly
    /// one UI and cannot interleave two preview polls.
    /// </remarks>
    public static BridgeService Bridge { get; } = new();

    public static App Instance => (App)Current;

    /// <summary>
    /// When true, closing the main window hides it instead of ending the app.
    /// </summary>
    /// <remarks>
    /// The lighting is in another process, so the user closing the window has
    /// said nothing about wanting the bridge to stop.
    /// </remarks>
    public static bool KeepRunningInTray { get; set; } = true;

    public App()
    {
        // Attach before InitializeComponent: a XAML parse failure in App.xaml
        // throws out of the constructor, and a handler installed afterwards
        // would never see it.
        UnhandledException += (_, args) =>
        {
            AppLog.Write("unhandled XAML exception", args.Exception);
            args.Handled = true;
        };

        AppLog.Write("App: constructing");
        EnsurePerMonitorDpi();
        InitializeComponent();
        AppLog.Write("App: resources loaded");
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        AppLog.Write("App: OnLaunched");

        // Captured here because OnLaunched always runs on the UI thread. A tray
        // signal arrives on another thread and must not create a window there.
        _uiQueue = DispatcherQueue.GetForCurrentThread();

        if (!TakeSingleInstance())
        {
            // Another copy owns the tray events; forwards the click and leaves.
            AppLog.Write("App: another instance is running; signalling it");
            UiSignals.SignalExisting(UiSignals.ShowMainName);
            Exit();
            return;
        }

        _signals = new UiSignals(
            onShowFlyout: () => OnUiThread(ShowFlyout),
            onShowMain: () => OnUiThread(ShowMainWindow));

        bool flyoutOnly = Environment.GetCommandLineArgs()
            .Any(argument => string.Equals(argument, "--tray-flyout", StringComparison.OrdinalIgnoreCase));

        if (flyoutOnly)
        {
            ShowFlyout();
        }
        else
        {
            ShowMainWindow();
        }

        _ = Bridge.StartAsync();
    }

    [System.Runtime.InteropServices.DllImport("user32.dll")]
    private static extern bool SetProcessDpiAwarenessContext(IntPtr value);

    /// <summary>
    /// Opt into per-monitor v2 before any window exists.
    /// </summary>
    /// <remarks>
    /// The manifest asks for it as well, but an unpackaged WinUI process does
    /// not always pick that up; without it every window size is interpreted as
    /// if the display were 96 dpi, and at 150% the tray panel comes out a third
    /// too small with its right-hand column clipped.
    ///
    /// The call fails harmlessly if awareness was already set.
    /// </remarks>
    private static void EnsurePerMonitorDpi()
    {
        // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 is the pseudo-handle -4.
        try
        {
            if (!SetProcessDpiAwarenessContext(new IntPtr(-4)))
            {
                AppLog.Write("DPI awareness was already set (or refused); continuing");
            }
        }
        catch (Exception error)
        {
            AppLog.Write("could not set DPI awareness", error);
        }
    }

    private static bool TakeSingleInstance()
    {
        try
        {
            _instanceMutex = new Mutex(initiallyOwned: true, @"Local\ATK.ChromaBridge.App", out bool created);
            return created;
        }
        catch (Exception error)
        {
            AppLog.Write("could not create the app mutex", error);
            return true;
        }
    }

    private void OnUiThread(Action action)
    {
        var queue = _uiQueue;
        if (queue is null || queue.HasThreadAccess)
        {
            action();
            return;
        }
        if (!queue.TryEnqueue(() => action()))
        {
            AppLog.Write("could not dispatch a tray signal to the UI thread");
        }
    }

    /// <summary>Bring the main window up, creating it on first use.</summary>
    public static void ShowMainWindow()
    {
        var app = Instance;
        if (app._mainWindow is null)
        {
            app._mainWindow = new MainWindow();
        }
        app._mainWindow.WindowApp.Show();
        app._mainWindow.Activate();
        app._flyout?.AppWindow.Hide();
    }

    /// <summary>Show the tray panel.</summary>
    public static void ShowFlyout()
    {
        var app = Instance;
        app._flyout ??= new TrayFlyout();
        app._flyout.ShowPanel();
    }

    /// <summary>Let the window close for real, e.g. from the tray Quit button.</summary>
    public static void AllowShutdown()
    {
        KeepRunningInTray = false;
        Instance._mainWindow?.WindowApp.Hide();
    }
}
