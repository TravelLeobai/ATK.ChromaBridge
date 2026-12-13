using ATK.ChromaBridge.Contracts;
using ATK.ChromaBridge.Interop;
using CommunityToolkit.Mvvm.ComponentModel;
using System.Collections.ObjectModel;
using Microsoft.UI.Dispatching;
using System.Diagnostics;
using System.Globalization;

namespace ATK.ChromaBridge.App;

/// <summary>
/// The app's single source of truth: one pipe connection, two pollers, and the
/// observable values every page binds to.
/// </summary>
/// <remarks>
/// Polling happens on the UI thread's dispatcher queue rather than on a pool
/// thread. That is deliberate: a status update touches bound properties, and
/// marshalling each one would cost more than the update itself. The host does
/// the real work on its own thread, so nothing here is in the lighting path.
/// </remarks>
public sealed partial class BridgeService : ObservableObject
{
    private readonly BridgeClient _client = new();
    private DispatcherQueueTimer? _statusTimer;
    private DispatcherQueueTimer? _previewTimer;
    private bool _busy;
    private bool _starting;
    private Process? _spawnedHost;

    public event EventHandler<Preview>? PreviewChanged;

    public BridgeClient Client => _client;

    public bool IsConnected => _client.IsConnected;

    /// <summary>
    /// Whether anything is watching the preview.
    /// </summary>
    /// <remarks>
    /// Only the overview page needs 30 Hz of frames. When the user is looking at
    /// the tray panel, polling would copy the same frame thirty times a second
    /// down the pipe for nobody.
    /// </remarks>
    public bool PreviewWanted { get; set; }

    // ---- bound state -------------------------------------------------------

    [ObservableProperty]
    private string _connectionText = "Connecting to the bridge host…";

    [ObservableProperty]
    private bool _hostReachable;

    [ObservableProperty]
    private string _deviceName = "—";

    [ObservableProperty]
    private string _deviceModel = "—";

    [ObservableProperty]
    private bool _simulatedDevice;

    [ObservableProperty]
    private bool _deviceConnected;

    [ObservableProperty]
    private string _firmware = "—";

    [ObservableProperty]
    private string _protocolVersion = "—";

    [ObservableProperty]
    private string _sourceName = "—";

    [ObservableProperty]
    private string _sourceDetail = "";

    [ObservableProperty]
    private string _sourceAvailability = "—";

    [ObservableProperty]
    private string _chromaSummary = "Checking…";

    [ObservableProperty]
    private string _fps = "0.0";

    [ObservableProperty]
    private string _hidFps = "0";

    [ObservableProperty]
    private string _latencyP95 = "—";

    [ObservableProperty]
    private string _droppedFrames = "0";

    [ObservableProperty]
    private string _ledsWritten = "0";

    [ObservableProperty]
    private string _captureMs = "—";

    [ObservableProperty]
    private string _processMs = "—";

    [ObservableProperty]
    private string _writeMs = "—";

    [ObservableProperty]
    private string _targetRate = "—";

    [ObservableProperty]
    private string _effectiveRate = "—";

    [ObservableProperty]
    private string _memoryMb = "—";

    [ObservableProperty]
    private string _lastError = "";

    [ObservableProperty]
    private string _hostVersion = "—";

    [ObservableProperty]
    private string _sessionTraffic = "—";

    [ObservableProperty]
    private string _atkSummary = "—";

    [ObservableProperty]
    private string _activityLog = "";

    [ObservableProperty]
    private bool _paused;

    [ObservableProperty]
    private bool _autostart;

    /// <summary>
    /// The host log ring, newest last.
    /// </summary>
    /// <remarks>
    /// Capped: the panel and the log page are a window onto the host's ring, not
    /// a second unbounded copy of it.
    /// </remarks>
    public ObservableCollection<LogEntry> RecentLogs { get; } = new();

    private ulong _logCursor;

    public string ThemeLabel => "Follow system";

    // ---- lifecycle ---------------------------------------------------------

    public async Task StartAsync()
    {
        if (_starting)
        {
            return;
        }
        _starting = true;
        AppLog.Write($"startup: connecting to {Ipc.PipeName}");

        try
        {
            bool connected = await _client.ConnectAsync(TimeSpan.FromMilliseconds(1200));
            AppLog.Write($"startup: first connect attempt -> {connected} ({_client.LastError ?? "ok"})");
            if (!connected)
            {
                SpawnHost();
                connected = await _client.ConnectAsync(TimeSpan.FromSeconds(6));
                AppLog.Write($"startup: after spawning the host -> {connected} ({_client.LastError ?? "ok"})");
            }

            HostReachable = connected;
            HostVersion = _client.LastHostVersion ?? "unknown";
            ConnectionText = connected
                ? $"Connected to the bridge host {HostVersion}"
                : $"The bridge host is not running. {_client.LastError}";

            if (connected)
            {
                Append($"connected to host {HostVersion}");
                StartTimers();
                await RefreshStatusAsync();
                AppLog.Write("startup: pollers running");
            }
            else
            {
                Append(_client.LastError ?? "the host is not running");
            }
        }
        catch (Exception error)
        {
            AppLog.Write("startup failed", error);
            ConnectionText = $"startup failed: {error.Message}";
            Append($"startup failed: {error.Message}");
        }
        finally
        {
            _starting = false;
        }
    }

    private void StartTimers()
    {
        var queue = DispatcherQueue.GetForCurrentThread();
        if (queue is null)
        {
            return;
        }

        _statusTimer ??= queue.CreateTimer();
        _statusTimer.Interval = TimeSpan.FromMilliseconds(600);
        _statusTimer.Tick += async (_, _) => await RefreshStatusAsync();
        _statusTimer.Start();

        _previewTimer ??= queue.CreateTimer();
        // 30 Hz: the preview is the thing the user watches, and the host already
        // holds a latest-frame-wins slot, so asking faster than the output rate
        // would only copy the same frame twice.
        _previewTimer.Interval = TimeSpan.FromMilliseconds(33);
        _previewTimer.Tick += async (_, _) => await RefreshPreviewAsync();
        _previewTimer.Start();
    }

    /// <summary>
    /// Start the host when the app is launched on its own.
    /// </summary>
    /// <remarks>
    /// Looks beside the app first (the build copies it there), then in the
    /// native release folder, so a developer run works without installing
    /// anything.
    /// </remarks>
    private void SpawnHost()
    {
        foreach (var candidate in HostCandidates())
        {
            if (!File.Exists(candidate))
            {
                continue;
            }
            try
            {
                _spawnedHost = Process.Start(new ProcessStartInfo
                {
                    FileName = candidate,
                    UseShellExecute = false,
                    CreateNoWindow = false,
                });
                Append($"started the host from {Path.GetFileName(candidate)}");
                return;
            }
            catch (Exception error)
            {
                Append($"could not start the host: {error.Message}");
            }
        }
        Append("no atkbridge-host.exe was found beside the app");
    }

    private static IEnumerable<string> HostCandidates()
    {
        string baseDirectory = AppContext.BaseDirectory;
        yield return Path.Combine(baseDirectory, "atkbridge-host.exe");

        // Walk up to the repository root while the folder name still looks like
        // part of it, so a debug build finds native/target/release.
        var directory = new DirectoryInfo(baseDirectory);
        for (int depth = 0; depth < 6 && directory is not null; depth++)
        {
            yield return Path.Combine(directory.FullName, "native", "target", "release", "atkbridge-host.exe");
            yield return Path.Combine(directory.FullName, "native", "target", "debug", "atkbridge-host.exe");
            directory = directory.Parent;
        }
    }

    // ---- polling -----------------------------------------------------------

    public async Task RefreshStatusAsync()
    {
        if (_busy || !_client.IsConnected)
        {
            return;
        }
        _busy = true;
        try
        {
            var response = await _client.StatusWithStatsAsync();
            if (response is null)
            {
                ConnectionText = _client.LastError ?? "the host stopped answering";
                HostReachable = _client.IsConnected;
                AppLog.Write($"status poll failed: {_client.LastError}");
                return;
            }

            var status = response.Status;
            HostReachable = true;
            DeviceName = status.DeviceName;
            DeviceModel = status.DeviceModel;
            SimulatedDevice = status.Simulated;
            DeviceConnected = status.Connected;

            Firmware = status.Session?.Firmware ?? status.Atk?.Firmware ?? "not read";
            ProtocolVersion = status.Atk?.ProtocolVersion?.ToString(CultureInfo.InvariantCulture)
                              ?? status.Session?.ProtocolVersion?.ToString(CultureInfo.InvariantCulture)
                              ?? "not read";

            var source = status.Source;
            if (source is not null)
            {
                SourceName = source.Name;
                SourceDetail = source.Detail;
                SourceAvailability = source.Available
                    ? (source.Reason is null ? "available" : source.Reason)
                    : $"unavailable — {source.Reason}";
            }

            Fps = status.Metrics.Fps.ToString("0.0", CultureInfo.CurrentCulture);
            LatencyP95 = status.Metrics.LatencyP95Ms > 0
                ? status.Metrics.LatencyP95Ms.ToString("0.00", CultureInfo.CurrentCulture) + " ms"
                : "—";
            DroppedFrames = status.Metrics.DroppedFrames.ToString(CultureInfo.CurrentCulture);
            LedsWritten = status.Metrics.LedsWritten.ToString(CultureInfo.CurrentCulture);
            CaptureMs = status.Metrics.SourceMs.ToString("0.000", CultureInfo.CurrentCulture) + " ms";
            ProcessMs = status.Metrics.ProcessMs.ToString("0.000", CultureInfo.CurrentCulture) + " ms";
            WriteMs = status.Metrics.WriteMs.ToString("0.000", CultureInfo.CurrentCulture) + " ms";

            if (status.Scheduler is { } scheduler)
            {
                TargetRate = $"{scheduler.TargetHz} Hz";
                EffectiveRate = $"{scheduler.EffectiveHz} Hz";
                HidFps = scheduler.FramesWritten.ToString(CultureInfo.CurrentCulture);
            }

            if (response.SessionStats is { } stats)
            {
                SessionTraffic =
                    $"{stats.ReportsWritten} written · {stats.ReportsRead} read · " +
                    $"{stats.WriteFailures} failed · {stats.Denied} refused";
            }

            AtkSummary = SummariseAtk(status.Atk);
            LastError = status.LastError ?? string.Empty;
            Autostart = status.Autostart;

            using var process = Process.GetCurrentProcess();
            MemoryMb = (process.WorkingSet64 / (1024.0 * 1024.0)).ToString("0.0", CultureInfo.CurrentCulture) + " MB";
        }
        finally
        {
            _busy = false;
        }
    }

    private static string SummariseAtk(AtkStatus? atk)
    {
        if (atk is null)
        {
            return "not read yet";
        }
        var parts = new List<string>();
        if (atk.Travel is { } travel)
        {
            parts.Add($"travel {travel.TravelMin:0.###}–{travel.TravelMax:0.###} mm");
        }
        if (atk.DeadZone is { } zone)
        {
            parts.Add($"dead band {zone.Top:0.###}/{zone.Bottom:0.###} mm");
        }
        if (atk.ReportRateHz is { } rate)
        {
            parts.Add($"{rate} Hz polling");
        }
        if (atk.FailedReads.Count > 0)
        {
            parts.Add($"{atk.FailedReads.Count} read(s) refused");
        }
        return parts.Count == 0 ? "connected, nothing readable" : string.Join(" · ", parts);
    }

    private async Task RefreshPreviewAsync()
    {
        if (!_client.IsConnected || !PreviewWanted)
        {
            return;
        }
        var preview = await _client.PreviewAsync();
        if (preview is null || preview.Keys.Count == 0)
        {
            return;
        }
        PreviewChanged?.Invoke(this, preview);
    }

    // ---- actions -----------------------------------------------------------

    public async Task TogglePauseAsync()
    {
        var error = await _client.SetPausedAsync(!Paused);
        if (error is null)
        {
            Paused = !Paused;
            Append(Paused ? "lighting paused" : "lighting resumed");
        }
        else
        {
            Append($"pause failed: {error}");
        }
    }

    public async Task SetSourceAsync(string kind)
    {
        var error = await _client.SetSourceAsync(kind);
        Append(error is null ? $"source switched to {kind}" : $"source switch failed: {error}");
        await RefreshStatusAsync();
    }

    public async Task<IReadOnlyList<DeviceEntry>> ScanAsync()
    {
        var devices = await _client.ScanAsync();
        Append($"scan found {devices.Count} device entry(ies)");
        return devices;
    }

    public async Task SelectDeviceAsync(DeviceEntry entry)
    {
        var error = await _client.SelectDeviceAsync(entry.Backend, entry.ModelId, entry.HidPath);
        Append(error is null ? $"selected {entry.Name}" : $"selection failed: {error}");
        await RefreshStatusAsync();
    }

    public Task RefreshDeviceStatusAsync() => _client.RefreshDeviceStatusAsync();

    public Task ReleaseAsync() => _client.ReleaseAsync();

    public Task CaptureBaselineAsync() => _client.CaptureBaselineAsync();

    public Task FaultInjectionAsync(ulong milliseconds) => _client.MockDisconnectAsync(milliseconds);

    public async Task<string?> DiagnosticsAsync() => await _client.DiagnosticsAsync();

    public async Task<string?> SettingsJsonAsync() => await _client.SettingsJsonAsync();

    public async Task<string?> ApplySettingsAsync(string json)
    {
        var error = await _client.ApplySettingsAsync(json);
        Append(error is null ? "settings applied" : $"settings rejected: {error}");
        await RefreshStatusAsync();
        return error;
    }

    public void ReportFatal(string message) => Append($"UI error: {message}");

    /// <summary>Connect if the pipe is not already open.</summary>
    public async Task<bool> EnsureConnectedAsync()
    {
        if (_client.IsConnected)
        {
            return true;
        }
        bool connected = await _client.ConnectAsync(TimeSpan.FromMilliseconds(1200));
        if (connected)
        {
            HostReachable = true;
            HostVersion = _client.LastHostVersion ?? "unknown";
            ConnectionText = $"Connected to the bridge host {HostVersion}";
            StartTimers();
        }
        return connected;
    }

    public Task<StatusResponse?> StatusWithStatsAsync() => _client.StatusWithStatsAsync();

    /// <summary>Enable or disable autostart. The host owns the Run key.</summary>
    public async Task<AutostartResponse?> SetAutostartAsync(bool enabled)
    {
        var result = await _client.SetAutostartAsync(enabled);
        if (result is not null)
        {
            Autostart = result.Enabled;
            Append(result.Enabled ? "autostart enabled" : "autostart disabled");
        }
        return result;
    }

    /// <summary>Ask the host to exit. The lighting stops when it does.</summary>
    public async Task ShutdownHostAsync()
    {
        Append("asking the host to shut down");
        await _client.ShutdownAsync();
    }

    /// <summary>Merge host log entries into the local view.</summary>
    public void AppendLogs(IReadOnlyList<LogEntry> entries)
    {
        foreach (var entry in entries)
        {
            if (entry.Seq <= _logCursor && RecentLogs.Count > 0)
            {
                continue;
            }
            RecentLogs.Add(entry);
            _logCursor = Math.Max(_logCursor, entry.Seq);
        }

        while (RecentLogs.Count > 2000)
        {
            RecentLogs.RemoveAt(0);
        }
    }

    /// <summary>Pull the newest host log entries once.</summary>
    public async Task PullLogsAsync()
    {
        var logs = await _client.LogsAsync(_logCursor);
        if (logs is not null)
        {
            _logCursor = logs.Next;
            AppendLogs(logs.Entries);
        }
    }

    private void Append(string line)
    {
        string stamp = DateTime.Now.ToString("HH:mm:ss", CultureInfo.CurrentCulture);
        string combined = $"{stamp}  {line}";
        ActivityLog = string.IsNullOrEmpty(ActivityLog)
            ? combined
            : combined + Environment.NewLine + ActivityLog;

        // Keep the log bounded; a runaway error loop must not grow the window.
        if (ActivityLog.Length > 20000)
        {
            ActivityLog = ActivityLog[..20000];
        }
    }
}
