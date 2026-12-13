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

    // Rate measurement. The host reports counters, not rates, so a rate is a
    // difference between two polls divided by the wall time between them. No
    // difference yet means "—", never a guess.
    private long _rateTimestamp;
    private ulong? _previousSamples;
    private ulong? _previousFramesWritten;

    private int _chromaTicks;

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

    // ---- honest status ---------------------------------------------------
    //
    // Every one of these starts at "unknown" and only leaves it when the host
    // said so. That is deliberate: the previous build had a `ChromaSummary`
    // that read "Checking…" forever, which looks like a status and is not one.

    /// <summary>What to show when the host has not reported a fact.</summary>
    public const string Unknown = "未知（后台未上报）";

    public const string ToneOk = "ok";
    public const string ToneWarn = "warn";
    public const string ToneBad = "bad";
    public const string ToneUnknown = "unknown";
    public const string ToneInfo = "info";

    [ObservableProperty]
    private string _razerServiceValue = Unknown;

    [ObservableProperty]
    private string _razerServiceDetail = "后台未上报 / not reported by the host";

    [ObservableProperty]
    private string _razerServiceTone = ToneUnknown;

    [ObservableProperty]
    private string _lampArrayValue = Unknown;

    [ObservableProperty]
    private string _lampArrayDetail = "后台未上报 / not reported by the host";

    [ObservableProperty]
    private string _lampArrayTone = ToneUnknown;

    [ObservableProperty]
    private string _driverValue = Unknown;

    [ObservableProperty]
    private string _driverDetail = "后台未上报 / not reported by the host";

    [ObservableProperty]
    private string _driverTone = ToneUnknown;

    /// <summary>
    /// Chroma Studio's view of this bridge. Unverified until a human says
    /// otherwise; nothing in this app can promote it on its own.
    /// </summary>
    [ObservableProperty]
    private string _studioValue = "未验证 / Unverified";

    [ObservableProperty]
    private string _studioDetail = "后台未上报 / not reported — 默认按未验证处理";

    [ObservableProperty]
    private string _studioTone = ToneUnknown;

    [ObservableProperty]
    private string _deviceRealityValue = Unknown;

    [ObservableProperty]
    private string _deviceRealityDetail = "后台未连接 / the host is not connected";

    [ObservableProperty]
    private string _deviceRealityTone = ToneUnknown;

    [ObservableProperty]
    private string _controlValue = Unknown;

    [ObservableProperty]
    private string _controlDetail = "后台未连接 / the host is not connected";

    [ObservableProperty]
    private string _controlTone = ToneUnknown;

    [ObservableProperty]
    private string _inputFps = "—";

    [ObservableProperty]
    private string _outputFps = "—";

    [ObservableProperty]
    private string _bridgeLatency = "—";

    [ObservableProperty]
    private string _ratesNote = "等待后台上报计数器…";

    [ObservableProperty]
    private bool _hostNoticeOpen;

    [ObservableProperty]
    private string _hostNotice = string.Empty;

    // ---- Chroma access page ----------------------------------------------

    [ObservableProperty]
    private bool _virtualDeviceOn;

    [ObservableProperty]
    private bool _virtualToggleEnabled;

    [ObservableProperty]
    private string _virtualBlockedReason = "状态未就绪：后台未上报虚拟设备状态";

    [ObservableProperty]
    private string _virtualDeviceDetail = Unknown;

    [ObservableProperty]
    private string _topologyValue = Unknown;

    /// <summary>The topology the host reports, as a wire id, for the selector.</summary>
    [ObservableProperty]
    private string _topologyTag = string.Empty;

    [ObservableProperty]
    private string _driverSignatureValue = Unknown;

    [ObservableProperty]
    private string _driverVersionValue = Unknown;

    [ObservableProperty]
    private string _driverPathValue = Unknown;

    [ObservableProperty]
    private string _studioEvidenceValue = "—";

    [ObservableProperty]
    private string _accessNotice = string.Empty;

    /// <summary>The host's own words when it refused or malformed the reply.</summary>
    /// <remarks>
    /// Kept apart from <see cref="AccessNotice"/> so the page can show a short
    /// sentence in the bar and the raw text underneath: the exact string is the
    /// evidence that the host predates the op, and hiding it would make the
    /// support report weaker.
    /// </remarks>
    [ObservableProperty]
    private string _accessDiagnostic = string.Empty;

    /// <summary>The verification list, newest report wins.</summary>
    public ObservableCollection<NativeCheckRow> NativeChecks { get; } = new();

    /// <summary>Whether the last Chroma access poll produced anything at all.</summary>
    public bool ChromaAccessReported { get; private set; }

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
                await RefreshChromaAccessAsync();
                AppLog.Write("startup: pollers running");
            }
            else
            {
                UpdateHostNotice();
                ApplyChromaAccess(null, "后台未连接 / the host is not connected");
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

    /// <summary>Create the pollers once, then just start them.</summary>
    /// <remarks>
    /// The handlers are subscribed only when the timer is created. Subscribing on
    /// every call — which is what a reconnect used to do — adds a second
    /// identical tick handler, so every poll would run twice and the Chroma
    /// cadence would halve.
    /// </remarks>
    private void StartTimers()
    {
        var queue = DispatcherQueue.GetForCurrentThread();
        if (queue is null)
        {
            return;
        }

        if (_statusTimer is null)
        {
            _statusTimer = queue.CreateTimer();
            _statusTimer.Interval = TimeSpan.FromMilliseconds(600);
            _statusTimer.Tick += async (_, _) => await RefreshStatusAsync();
        }
        _statusTimer.Start();

        if (_previewTimer is null)
        {
            _previewTimer = queue.CreateTimer();
            // 30 Hz: the preview is the thing the user watches, and the host
            // already holds a latest-frame-wins slot, so asking faster than the
            // output rate would only copy the same frame twice.
            _previewTimer.Interval = TimeSpan.FromMilliseconds(33);
            _previewTimer.Tick += async (_, _) => await RefreshPreviewAsync();
        }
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
        if (_busy)
        {
            return;
        }

        if (!_client.IsConnected)
        {
            // The host is a separate process the user can kill. Once the pipe is
            // gone nothing on the page is being measured any more, so the
            // measured values stop claiming to be current.
            if (HostReachable)
            {
                HostReachable = false;
                ConnectionText = "后台未连接 / the bridge host is not running — 数值已停止更新";
                UpdateHostNotice();
                MarkValuesStale();
                ApplyChromaAccess(null, _client.LastError);
                AppLog.Write("the connection to the host was lost; values marked unknown");
            }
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
                UpdateHostNotice();
                AppLog.Write($"status poll failed: {_client.LastError}");
                return;
            }

            var status = response.Status;
            HostReachable = true;
            UpdateHostNotice();
            DeviceName = string.IsNullOrWhiteSpace(status.DeviceName) ? "unknown" : status.DeviceName;
            DeviceModel = string.IsNullOrWhiteSpace(status.DeviceModel) ? "unknown" : status.DeviceModel;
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

            // A host that omits the metrics block must not take the process down;
            // the values it would have filled simply read as unmeasured.
            if (status.Metrics is { } metrics)
            {
                Fps = metrics.Fps.ToString("0.0", CultureInfo.CurrentCulture);
                LatencyP95 = metrics.LatencyP95Ms > 0
                    ? metrics.LatencyP95Ms.ToString("0.00", CultureInfo.CurrentCulture) + " ms"
                    : "—";
                DroppedFrames = metrics.DroppedFrames.ToString(CultureInfo.CurrentCulture);
                LedsWritten = metrics.LedsWritten.ToString(CultureInfo.CurrentCulture);
                CaptureMs = metrics.SourceMs.ToString("0.000", CultureInfo.CurrentCulture) + " ms";
                ProcessMs = metrics.ProcessMs.ToString("0.000", CultureInfo.CurrentCulture) + " ms";
                WriteMs = metrics.WriteMs.ToString("0.000", CultureInfo.CurrentCulture) + " ms";
            }
            else
            {
                Fps = "—";
                LatencyP95 = "—";
                DroppedFrames = "—";
                LedsWritten = "—";
                CaptureMs = "—";
                ProcessMs = "—";
                WriteMs = "—";
            }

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

            UpdateDeviceReality(status);
            UpdateControlOwnership(status);
            UpdateRates(status, source, status.Scheduler);

            using var process = Process.GetCurrentProcess();
            MemoryMb = (process.WorkingSet64 / (1024.0 * 1024.0)).ToString("0.0", CultureInfo.CurrentCulture) + " MB";

            // Chroma access is the expensive one (services, registry, device
            // enumeration, a signature check). Five status ticks — about three
            // seconds — is often enough for facts that change when a service
            // restarts, not when a frame lands.
            if (++_chromaTicks >= 5)
            {
                _chromaTicks = 0;
                await RefreshChromaAccessAsync();
            }
        }
        finally
        {
            _busy = false;
        }
    }

    /// <summary>
    /// Say plainly that nothing below the line was measured.
    /// </summary>
    private void UpdateHostNotice()
    {        if (HostReachable)
        {
            HostNoticeOpen = false;
            HostNotice = string.Empty;
            return;
        }

        HostNoticeOpen = true;
        HostNotice =
            "后台未连接 / the bridge host is not running — 以下每一项都显示为「未知（后台未上报）」，" +
            "不会用默认值、示例值或上一次的结果填充。";
    }

    /// <summary>
    /// Drop every measured value back to "unknown" when the pipe goes away.
    /// </summary>
    /// <remarks>
    /// Keeping the last numbers on screen after the host died would make them
    /// look current. They are not: nothing is sampling any more.
    /// </remarks>
    private void MarkValuesStale()
    {
        SetDeviceReality(Unknown, "后台未连接 / the host is not connected", ToneUnknown);

        ControlValue = Unknown;
        ControlDetail = "后台未连接 / the host is not connected";
        ControlTone = ToneUnknown;

        InputFps = "—";
        OutputFps = "—";
        BridgeLatency = "—";
        RatesNote = "后台未连接，采样已停止 / the host is not connected; sampling stopped";

        _rateTimestamp = 0;
        _previousSamples = null;
        _previousFramesWritten = null;
    }

    /// <summary>Input rate, output rate and software latency, or a dash.</summary>
    private void UpdateRates(BridgeStatus status, SourceStatus? source, SchedulerStats? scheduler)
    {
        long now = Stopwatch.GetTimestamp();

        if (_rateTimestamp == 0)
        {
            _rateTimestamp = now;
        }
        else
        {
            double seconds = (now - _rateTimestamp) / (double)Stopwatch.Frequency;
            if (seconds >= 0.2)
            {
                if (source is { } current &&
                    _previousSamples is { } previousSamples &&
                    current.Samples >= previousSamples)
                {
                    InputFps = FormatRate((current.Samples - previousSamples) / seconds);
                }

                if (scheduler is { } currentScheduler &&
                    _previousFramesWritten is { } previousFrames &&
                    currentScheduler.FramesWritten >= previousFrames)
                {
                    OutputFps = FormatRate(
                        (currentScheduler.FramesWritten - previousFrames) / seconds);
                }

                _rateTimestamp = now;
            }
        }

        _previousSamples = source?.Samples;
        _previousFramesWritten = scheduler?.FramesWritten;

        var metrics = status.Metrics;
        double software = (metrics?.SourceMs ?? 0)
                          + (metrics?.ProcessMs ?? 0)
                          + (metrics?.MapMs ?? 0)
                          + (metrics?.WriteMs ?? 0);
        BridgeLatency = software > 0
            ? software.ToString("0.00", CultureInfo.CurrentCulture) + " ms"
            : "—";

        RatesNote = InputFps == "—" || OutputFps == "—"
            ? "帧率按后台计数器的两次采样差值实测；差值还没攒够时显示「—」。"
            : $"实测于 {DateTime.Now:HH:mm:ss}；延迟为采集+处理+映射+写入四段之和（最近一帧）。";
    }

    private static string FormatRate(double perSecond) =>
        perSecond.ToString("0.0", CultureInfo.CurrentCulture) + " /s";

    /// <summary>Real board or simulator — the two are never merged into one word.</summary>
    private void UpdateDeviceReality(BridgeStatus status)
    {
        if (!HostReachable)
        {
            SetDeviceReality(Unknown, "后台未连接 / the host is not connected", ToneUnknown);
            return;
        }

        if (!status.Connected)
        {
            SetDeviceReality(
                "未连接 / Not connected",
                string.IsNullOrWhiteSpace(status.LastError)
                    ? $"{DeviceName} ({DeviceModel}) — 后台没有打开任何设备"
                    : status.LastError!,
                ToneBad);
            return;
        }

        string transport = status.Session?.Transport ?? "transport 未上报";

        if (status.Simulated)
        {
            SetDeviceReality(
                "模拟设备 / Simulated device",
                $"{DeviceName} · {DeviceModel} · 不产生任何 USB 流量 / no USB traffic",
                ToneWarn);
            return;
        }

        SetDeviceReality(
            "真实 ATK 设备 / Real ATK device",
            $"{DeviceName} · {DeviceModel} · {transport}",
            ToneOk);
    }

    private void SetDeviceReality(string value, string detail, string tone)
    {
        DeviceRealityValue = value;
        DeviceRealityDetail = detail;
        DeviceRealityTone = tone;
    }

    /// <summary>Who is writing the board right now.</summary>
    private void UpdateControlOwnership(BridgeStatus status)
    {
        if (!HostReachable)
        {
            ControlValue = Unknown;
            ControlDetail = "后台未连接 / the host is not connected";
            ControlTone = ToneUnknown;
            return;
        }

        var source = status.Source;

        if (!status.Connected)
        {
            ControlValue = "无输出目标 / No output target";
            ControlDetail = "没有设备可写，灯效归键盘自身固件 / nothing is being written";
            ControlTone = ToneBad;
            return;
        }

        bool off = source is null || string.Equals(source.Kind, "off", StringComparison.OrdinalIgnoreCase);

        if (Paused || off)
        {
            ControlValue = "键盘自身固件 / Board firmware";
            ControlDetail = Paused
                ? "桥接已暂停 / the bridge is paused — 没有帧被写入"
                : "光源为 off / the source is off — 键盘保持自己的灯效";
            ControlTone = ToneWarn;
            return;
        }

        ControlValue = "桥接输出 / Bridge output";
        string simulatedSource = source!.Simulated ? " · 模拟源 / simulated source" : " · 真实数据源 / real source";
        string available = source.Available ? "可用 / available" : $"不可用 / unavailable — {source.Reason ?? "no reason given"}";
        ControlDetail = $"来源 {source.Name} ({source.Kind}){simulatedSource} · {available}";
        ControlTone = source.Available ? ToneOk : ToneWarn;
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

    // ---- Chroma access -----------------------------------------------------

    /// <summary>
    /// Re-read the Chroma / LampArray / driver facts.
    /// </summary>
    /// <remarks>
    /// A host that does not implement the op answers with an error, and this
    /// ends in <see cref="ApplyChromaAccess"/> with null: every field falls back
    /// to "unknown (the host did not report it)". Nothing here raises.
    /// </remarks>
    public async Task RefreshChromaAccessAsync()
    {
        if (!_client.IsConnected)
        {
            ApplyChromaAccess(null, "后台未连接 / the host is not connected");
            return;
        }

        ChromaAccessResponse? response;
        try
        {
            response = await _client.ChromaAccessAsync();
        }
        catch (Exception error)
        {
            AppLog.Write("the Chroma access poll threw", error);
            ApplyChromaAccess(null, $"读取 Chroma 接入状态时出错：{error.Message}");
            return;
        }

        ApplyChromaAccess(response, _client.LastError);
    }

    private void ApplyChromaAccess(ChromaAccessResponse? response, string? transportNote)
    {
        var access = response?.Access;
        ChromaAccessReported = access is not null;

        if (access is null)
        {
            // Two different sentences, deliberately. The card detail says what
            // is missing ("not reported"); the notice on the Chroma page keeps
            // the host's own words, which is the evidence for why.
            string reason = response?.Unavailable is { Length: > 0 } unavailable
                ? unavailable
                : !_client.IsConnected
                    ? "后台未连接 / the host is not connected"
                    : transportNote is { Length: > 0 }
                        ? "后台未实现或拒绝了 chroma-access / not implemented by this host"
                        : "后台未上报 / not reported";

            bool hasExtraDetail = transportNote is { Length: > 0 }
                                  && !string.Equals(transportNote, reason, StringComparison.Ordinal);

            AccessNotice = reason;
            AccessDiagnostic = hasExtraDetail ? $"后台原话 / host said: {transportNote}" : string.Empty;

            RazerServiceValue = Unknown;
            RazerServiceDetail = reason;
            RazerServiceTone = ToneUnknown;

            LampArrayValue = Unknown;
            LampArrayDetail = reason;
            LampArrayTone = ToneUnknown;

            DriverValue = Unknown;
            DriverDetail = reason;
            DriverTone = ToneUnknown;
            DriverSignatureValue = Unknown;
            DriverVersionValue = Unknown;
            DriverPathValue = Unknown;

            StudioValue = "未验证 / Unverified";
            StudioDetail = "后台未上报，按未验证处理 / not reported, treated as unverified";
            StudioTone = ToneUnknown;
            StudioEvidenceValue = "—";

            VirtualDeviceOn = false;
            VirtualToggleEnabled = false;
            VirtualDeviceDetail = $"通告状态 / advertisement: {Unknown}";
            VirtualBlockedReason = "状态未就绪：" + reason;

            TopologyValue = Unknown;

            NativeChecks.Clear();
            NativeChecks.Add(new NativeCheckRow(
                "原生接入验证 / Native link checks",
                Unknown,
                "—",
                reason,
                ToneUnknown));
            return;
        }

        AccessNotice = response?.Supported == false
            ? response.Unavailable ?? "后台声明不支持该查询 / the host says it cannot answer"
            : string.Empty;
        AccessDiagnostic = string.Empty;

        ApplyRazerService(access.RazerService);
        ApplyLampArray(access.LampArray);
        ApplyDriver(access.Driver);
        ApplyStudioLink(access.Studio);
        ApplyVirtualDevice(access.VirtualDevice, access.Topologies);
        ApplyVerification(access.Verification);
    }

    private void ApplyRazerService(ChromaServiceStatus? razer)
    {
        if (razer is null)
        {
            RazerServiceValue = Unknown;
            RazerServiceDetail = "后台未上报 Razer 服务状态 / not reported";
            RazerServiceTone = ToneUnknown;
            return;
        }

        string state = Normalise(razer.State);

        if (razer.Running == true || state is "running")
        {
            RazerServiceValue = "运行中 / Running";
            RazerServiceTone = ToneOk;
        }
        else if (razer.SdkInstalled == false || state is "not-installed" or "notinstalled" or "absent" or "missing")
        {
            RazerServiceValue = "未安装 / Not installed";
            RazerServiceTone = ToneBad;
        }
        else if (razer.Running == false || state is "stopped" or "not-running" or "idle")
        {
            RazerServiceValue = "未运行 / Not running";
            RazerServiceTone = ToneWarn;
        }
        else if (!string.IsNullOrWhiteSpace(razer.State) && state != "unknown")
        {
            RazerServiceValue = razer.State!;
            RazerServiceTone = ToneInfo;
        }
        else
        {
            RazerServiceValue = Unknown;
            RazerServiceTone = ToneUnknown;
        }

        RazerServiceDetail = Join(
            razer.ServiceName is { Length: > 0 } name ? $"服务 / service: {name}" : null,
            razer.SdkInstalled is { } sdk ? (sdk ? "SDK 已安装 / installed" : "SDK 未安装 / not installed") : null,
            razer.SdkPath is { Length: > 0 } path ? $"路径 / path: {path}" : null,
            razer.Detail);
    }

    private void ApplyLampArray(LampArrayStatus? lampArray)
    {
        if (lampArray is null)
        {
            LampArrayValue = Unknown;
            LampArrayDetail = "后台未上报 LampArray 状态 / not reported";
            LampArrayTone = ToneUnknown;
            return;
        }

        var devices = lampArray.Devices ?? Array.Empty<string>();
        int count = lampArray.Count ?? devices.Count;

        if (lampArray.Present == true)
        {
            LampArrayValue = $"已检测到 {count} 个 / {count} present";
            LampArrayTone = ToneOk;
            LampArrayDetail = devices.Count > 0
                ? string.Join("；", devices)
                : lampArray.Detail ?? "本机存在 LampArray 设备 / at least one LampArray is present";
        }
        else if (lampArray.Present == false)
        {
            LampArrayValue = "未检测到 / None detected";
            LampArrayTone = ToneWarn;
            LampArrayDetail = lampArray.Detail
                ?? "本机没有 LampArray 设备 / no LampArray device on this machine";
        }
        else
        {
            LampArrayValue = Unknown;
            LampArrayTone = ToneUnknown;
            LampArrayDetail = lampArray.Detail ?? "后台没有说本机有没有 LampArray 设备";
        }
    }

    private void ApplyDriver(VirtualDriverStatus? driver)
    {
        if (driver is null)
        {
            DriverValue = Unknown;
            DriverDetail = "后台未上报驱动状态 / not reported";
            DriverTone = ToneUnknown;
            DriverSignatureValue = Unknown;
            DriverVersionValue = Unknown;
            DriverPathValue = Unknown;
            return;
        }

        string state = Normalise(driver.State);
        bool loaded = driver.Loaded == true || state is "loaded" or "running" or "active";
        bool installed = driver.Installed == true || loaded || state is "installed" or "loaded";

        if (loaded)
        {
            DriverValue = "已加载 / Loaded";
            DriverTone = ToneOk;
        }
        else if (installed)
        {
            DriverValue = "已安装 / Installed（未加载 / not loaded）";
            DriverTone = ToneWarn;
        }
        else if (driver.Installed == false || state is "not-installed" or "notinstalled" or "absent")
        {
            DriverValue = "未安装 / Not installed";
            DriverTone = ToneBad;
        }
        else if (!string.IsNullOrWhiteSpace(driver.State) && state != "unknown")
        {
            DriverValue = driver.State!;
            DriverTone = ToneInfo;
        }
        else
        {
            DriverValue = Unknown;
            DriverTone = ToneUnknown;
        }

        DriverSignatureValue = !string.IsNullOrWhiteSpace(driver.Signature)
            ? driver.Signature!
            : driver.Signed switch
            {
                true => "已签名 / Signed",
                false => "未签名 / Unsigned",
                null => Unknown,
            };

        DriverVersionValue = driver.Version is { Length: > 0 } version ? version : Unknown;
        DriverPathValue = driver.Path is { Length: > 0 } path ? path : Unknown;
        DriverDetail = Join(driver.Detail, driver.Signed is { } signed ? (signed ? "签名有效 / valid signature" : "签名缺失或被拒 / signature missing or refused") : null);
    }

    private void ApplyStudioLink(StudioLinkStatus? studio)
    {
        if (studio is null)
        {
            // Not "pending", not "confirmed": nobody has looked.
            StudioValue = "未验证 / Unverified";
            StudioDetail = "后台未上报 / not reported — 默认按未验证处理";
            StudioTone = ToneUnknown;
            StudioEvidenceValue = "—";
            return;
        }

        string state = Normalise(studio.State);
        string evidence = EvidenceText(studio.Evidence);

        switch (state)
        {
            case "confirmed":
                StudioValue = "已确认 / Confirmed";
                StudioTone = ToneOk;
                break;
            case "pending":
                StudioValue = "待验证 / Pending verification";
                StudioTone = ToneWarn;
                break;
            default:
                StudioValue = "未验证 / Unverified";
                StudioTone = ToneUnknown;
                break;
        }

        StudioEvidenceValue = evidence;

        string evidenceCaveat = state == "confirmed" && string.IsNullOrWhiteSpace(studio.Evidence)
            ? "（无证据 / no evidence recorded）"
            : string.Empty;

        StudioDetail = Join(studio.Detail, $"证据 / evidence: {evidence}{evidenceCaveat}");
    }

    private void ApplyVirtualDevice(
        VirtualLampArrayStatus? virtualDevice,
        IReadOnlyList<string>? topologies)
    {
        string? reported = virtualDevice?.Topology ?? topologies?.FirstOrDefault();
        TopologyValue = DescribeTopology(reported);
        TopologyTag = TopologyId(reported);

        if (virtualDevice is null)
        {
            VirtualDeviceOn = false;
            VirtualToggleEnabled = false;
            VirtualDeviceDetail = "后台未上报虚拟设备状态 / not reported";
            VirtualBlockedReason = "状态未就绪：后台未上报虚拟设备状态";
            return;
        }

        VirtualDeviceOn = virtualDevice.Enabled == true;
        bool ready = virtualDevice.Ready == true;
        VirtualToggleEnabled = ready;
        VirtualBlockedReason = ready
            ? string.Empty
            : "状态未就绪：" + (virtualDevice.BlockedReason ?? "后台未说明原因 / the host gave no reason");

        string advertised = virtualDevice.Advertised switch
        {
            true => "已对外通告 / advertised",
            false => "未对外通告 / not advertised",
            null => "通告状态未上报",
        };

        VirtualDeviceDetail = Join(advertised, virtualDevice.Detail);
    }

    private void ApplyVerification(IReadOnlyList<VerificationItem>? items)
    {
        NativeChecks.Clear();

        if (items is null || items.Count == 0)
        {
            NativeChecks.Add(new NativeCheckRow(
                "原生接入验证 / Native link checks",
                Unknown,
                "—",
                "后台未上报任何验证项 / the host reported no checks",
                ToneUnknown));
            return;
        }

        foreach (var item in items)
        {
            string state = Normalise(item.State);
            (string text, string tone) = state switch
            {
                "pass" or "ok" or "confirmed" or "true" => ("通过 / Pass", ToneOk),
                "fail" or "error" or "false" => ("未通过 / Fail", ToneBad),
                "pending" => ("待验证 / Pending", ToneWarn),
                // "unknown" is the host saying it has not decided; "" is the host
                // saying nothing at all. Different facts, different words.
                "unknown" => ("未知 / Unknown", ToneUnknown),
                "" => (Unknown, ToneUnknown),
                _ => (item.State!, ToneInfo),
            };

            NativeChecks.Add(new NativeCheckRow(
                item.Label ?? item.Id ?? "（未命名检查 / unnamed check）",
                text,
                EvidenceText(item.Evidence),
                item.Detail ?? string.Empty,
                tone));
        }
    }

    /// <summary>Lower-case, dash-free, so "keyboard-63" and "Keyboard63" agree.</summary>
    private static string Normalise(string? value) =>
        value is null ? string.Empty : value.Trim().Replace("-", string.Empty).ToLowerInvariant();

    private static string EvidenceText(string? evidence) => Normalise(evidence) switch
    {
        "auto" or "automatic" or "detected" => "自动检测 / auto-detected",
        "user" or "manual" or "human" => "用户确认 / user-confirmed",
        "" => "无证据记录 / no evidence",
        _ => evidence!,
    };

    private static string DescribeTopology(string? topology) => Normalise(topology) switch
    {
        "keyboard63" => "63 键标准 / 63-key standard",
        "dualled126" or "dual126" => "126 LED 实验 / 126-LED dual (experimental)",
        "" => Unknown,
        _ => topology!,
    };

    /// <summary>The wire id for a topology, or empty when the host named neither.</summary>
    private static string TopologyId(string? topology) => Normalise(topology) switch
    {
        "keyboard63" or "63keyboard" => ATK.ChromaBridge.Contracts.Ipc.Topologies.Keyboard63,
        "dualled126" or "dual126" or "126dualled" => ATK.ChromaBridge.Contracts.Ipc.Topologies.DualLed126,
        _ => string.Empty,
    };

    private static string Join(params string?[] parts) =>
        string.Join(" · ", parts.Where(part => !string.IsNullOrWhiteSpace(part)));

    // ---- Chroma access actions --------------------------------------------

    public async Task<string?> SetVirtualDeviceAsync(bool enabled)
    {
        string? error = await _client.SetVirtualDeviceAsync(enabled);
        Append(error is null
            ? (enabled ? "virtual LampArray enabled" : "virtual LampArray disabled")
            : $"virtual LampArray switch failed: {error}");
        await RefreshChromaAccessAsync();
        return error;
    }

    public async Task<string?> SetTopologyAsync(string topology)
    {
        string? error = await _client.SetTopologyAsync(topology);
        Append(error is null ? $"topology changed to {topology}" : $"topology change failed: {error}");
        await RefreshChromaAccessAsync();
        return error;
    }

    /// <summary>
    /// Re-open the pipe if it is gone, then ask the host to re-read the board.
    /// </summary>
    /// <remarks>
    /// If the host process is dead this starts it again from the same places the
    /// startup path looks, because a "reconnect" button that only works while
    /// everything is already fine is not a reconnect button.
    /// </remarks>
    public async Task ReconnectAsync()
    {
        Append("reconnecting…");

        if (!_client.IsConnected)
        {
            bool connected = await _client.ConnectAsync(TimeSpan.FromMilliseconds(1200));
            if (!connected)
            {
                SpawnHost();
                connected = await _client.ConnectAsync(TimeSpan.FromSeconds(4));
            }

            HostReachable = connected;
            HostVersion = _client.LastHostVersion ?? HostVersion;
            ConnectionText = connected
                ? $"Connected to the bridge host {HostVersion}"
                : $"The bridge host is not running. {_client.LastError}";
            UpdateHostNotice();
            Append(connected ? $"reconnected to host {HostVersion}" : $"reconnect failed: {_client.LastError}");

            if (!connected)
            {
                ApplyChromaAccess(null, _client.LastError);
                return;
            }

            StartTimers();
        }

        string? error = await _client.RefreshDeviceStatusAsync();
        if (error is not null)
        {
            Append($"the host could not re-read the board: {error}");
        }

        await RefreshStatusAsync();
        await RefreshChromaAccessAsync();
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
            UpdateHostNotice();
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

/// <summary>
/// One line of the native-link verification list, already translated for the UI.
/// </summary>
/// <remarks>
/// The evidence column is the point: every claim says who made it, because "the
/// bridge detected it" and "the user says so" are not the same credibility.
/// </remarks>
public sealed record NativeCheckRow(
    string Label,
    string StateText,
    string Evidence,
    string Detail,
    string Tone);
