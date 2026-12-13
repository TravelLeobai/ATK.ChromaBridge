using System.Threading;

namespace ATK.ChromaBridge.App;

/// <summary>
/// Listens for tray clicks forwarded by the host.
/// </summary>
/// <remarks>
/// The tray icon belongs to the host (it outlives the window), but the panel it
/// opens is WinUI, which only exists here. The two are joined by two session
/// events: the host sets one, this listener wakes and tells the UI thread.
///
/// The app <em>creates</em> the events, so they exist as soon as it starts. That
/// ordering matters: if the host created them first and the app later opened
/// them, a click in between would be lost.
/// </remarks>
public sealed class UiSignals : IDisposable
{
    public const string ShowFlyoutName = @"Local\ATK.ChromaBridge.ShowFlyout";
    public const string ShowMainName = @"Local\ATK.ChromaBridge.ShowMain";

    private readonly EventWaitHandle _showFlyout;
    private readonly EventWaitHandle _showMain;
    private readonly Thread _thread;
    private volatile bool _running = true;

    public UiSignals(Action onShowFlyout, Action onShowMain)
    {
        _showFlyout = new EventWaitHandle(false, EventResetMode.AutoReset, ShowFlyoutName);
        _showMain = new EventWaitHandle(false, EventResetMode.AutoReset, ShowMainName);

        _thread = new Thread(() =>
        {
            var handles = new WaitHandle[] { _showFlyout, _showMain };
            while (_running)
            {
                int index;
                try
                {
                    index = WaitHandle.WaitAny(handles, 500);
                }
                catch (ObjectDisposedException)
                {
                    return;
                }

                switch (index)
                {
                    case 0:
                        AppLog.Write("signal: show flyout");
                        onShowFlyout();
                        break;
                    case 1:
                        AppLog.Write("signal: show main window");
                        onShowMain();
                        break;
                    default:
                        // Timeout: loop so a shutdown can be noticed.
                        break;
                }
            }
        })
        {
            IsBackground = true,
            Name = "tray-signals",
        };
        _thread.Start();
    }

    /// <summary>
    /// Set an event owned by another instance of this app.
    /// </summary>
    /// <remarks>
    /// Opening an event set by someone else is the cheap way to forward a tray
    /// click without a second pipe connection.
    /// </remarks>
    public static bool SignalExisting(string name)
    {
        try
        {
            if (EventWaitHandle.TryOpenExisting(name, out var handle))
            {
                using (handle)
                {
                    return handle.Set();
                }
            }
        }
        catch (Exception error)
        {
            AppLog.Write($"could not signal {name}", error);
        }
        return false;
    }

    public void Dispose()
    {
        _running = false;
        _showFlyout.Dispose();
        _showMain.Dispose();
    }
}
