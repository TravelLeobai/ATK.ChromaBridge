using System.Text.Json.Serialization;

namespace ATK.ChromaBridge.Contracts;

/// <summary>
/// Wire contract between the WinUI app and the background host.
/// </summary>
/// <remarks>
/// This mirrors <c>bridge-core::ipc</c> exactly. The framing is a 4-byte
/// little-endian length followed by that many bytes of UTF-8 JSON, so the
/// declared type is the first thing either side reads.
///
/// Hand-written rather than generated on purpose: a generator would happily
/// "fix" a mismatch, and a silent mismatch here shows up as a UI that quietly
/// stops updating instead of a build error.
/// </remarks>
public static class Ipc
{
    public const string PipeName = @"\\.\pipe\ATK.ChromaBridge.v1";
    public const uint ProtocolVersion = 1;
    public const int MaxMessage = 16 * 1024 * 1024;

    public static class Ops
    {
        public const string Hello = "hello";
        public const string Status = "status";
        public const string Preview = "preview";
        public const string Settings = "settings";
        public const string ApplySettings = "apply-settings";
        public const string SelectDevice = "select-device";
        public const string Scan = "scan";
        public const string RefreshDeviceStatus = "refresh-device-status";
        public const string Release = "release";
        public const string CaptureBaseline = "capture-baseline";
        public const string SetPaused = "set-paused";
        public const string SetSource = "set-source";
        public const string MockDisconnect = "mock-disconnect";
        public const string Diagnostics = "diagnostics";
        public const string Logs = "logs";
        public const string SetAutostart = "set-autostart";
        public const string LogPath = "log-path";
        public const string Shutdown = "shutdown";
        public const string Ok = "ok";
        public const string Error = "error";
        public const string Devices = "devices";
    }
}

public sealed record HelloRequest(
    [property: JsonPropertyName("op")] string Op,
    [property: JsonPropertyName("client")] string Client,
    [property: JsonPropertyName("version")] uint Version)
{
    public static HelloRequest Create(string client) =>
        new(Ipc.Ops.Hello, client, Ipc.ProtocolVersion);
}

public sealed record HelloCommand([property: JsonPropertyName("op")] string Op)
{
    public static readonly HelloCommand Status = new(Ipc.Ops.Status);
    public static readonly HelloCommand Preview = new(Ipc.Ops.Preview);
    public static readonly HelloCommand Settings = new(Ipc.Ops.Settings);
    public static readonly HelloCommand Scan = new(Ipc.Ops.Scan);
    public static readonly HelloCommand RefreshDeviceStatus = new(Ipc.Ops.RefreshDeviceStatus);
    public static readonly HelloCommand Release = new(Ipc.Ops.Release);
    public static readonly HelloCommand CaptureBaseline = new(Ipc.Ops.CaptureBaseline);
    public static readonly HelloCommand Diagnostics = new(Ipc.Ops.Diagnostics);
    public static readonly HelloCommand LogPath = new(Ipc.Ops.LogPath);
    public static readonly HelloCommand Shutdown = new(Ipc.Ops.Shutdown);
}

public sealed record ApplySettingsRequest(
    [property: JsonPropertyName("op")] string Op,
    [property: JsonPropertyName("settings")] string Settings)
{
    public ApplySettingsRequest(string settings) : this(Ipc.Ops.ApplySettings, settings) { }
}

public sealed record SelectDeviceRequest(
    [property: JsonPropertyName("op")] string Op,
    [property: JsonPropertyName("backend")] string Backend,
    [property: JsonPropertyName("model_id")] string ModelId,
    [property: JsonPropertyName("hid_path")] string? HidPath)
{
    public SelectDeviceRequest(string backend, string modelId, string? hidPath)
        : this(Ipc.Ops.SelectDevice, backend, modelId, hidPath) { }
}

public sealed record SetPausedRequest(
    [property: JsonPropertyName("op")] string Op,
    [property: JsonPropertyName("paused")] bool Paused)
{
    public SetPausedRequest(bool paused) : this(Ipc.Ops.SetPaused, paused) { }
}

public sealed record SetSourceRequest(
    [property: JsonPropertyName("op")] string Op,
    [property: JsonPropertyName("kind")] string Kind)
{
    public SetSourceRequest(string kind) : this(Ipc.Ops.SetSource, kind) { }
}

public sealed record LogsRequest(
    [property: JsonPropertyName("op")] string Op,
    [property: JsonPropertyName("since")] ulong Since)
{
    public LogsRequest(ulong since) : this(Ipc.Ops.Logs, since) { }
}

public sealed record SetAutostartRequest(
    [property: JsonPropertyName("op")] string Op,
    [property: JsonPropertyName("enabled")] bool Enabled)
{
    public SetAutostartRequest(bool enabled) : this(Ipc.Ops.SetAutostart, enabled) { }
}

public sealed record MockDisconnectRequest(
    [property: JsonPropertyName("op")] string Op,
    [property: JsonPropertyName("reconnect_after_ms")] ulong ReconnectAfterMs)
{
    public MockDisconnectRequest(ulong ms) : this(Ipc.Ops.MockDisconnect, ms) { }
}

// ---------------------------------------------------------------------------
// responses
// ---------------------------------------------------------------------------

public sealed record HelloResponse(
    [property: JsonPropertyName("version")] uint Version,
    [property: JsonPropertyName("host_version")] string HostVersion);

public sealed record ErrorResponse([property: JsonPropertyName("message")] string Message);

/// <summary>One line of the host's log ring.</summary>
public sealed record LogEntry(
    [property: JsonPropertyName("seq")] ulong Seq,
    [property: JsonPropertyName("ts_ms")] ulong TsMs,
    [property: JsonPropertyName("unix_ms")] ulong UnixMs,
    [property: JsonPropertyName("level")] string Level,
    [property: JsonPropertyName("target")] string Target,
    [property: JsonPropertyName("message")] string Message)
{
    public string Timestamp =>
        UnixMs == 0
            ? $"+{TsMs / 1000.0:0.0}s"
            : DateTimeOffset.FromUnixTimeMilliseconds((long)UnixMs)
                .ToLocalTime()
                .ToString("HH:mm:ss.fff");

    public string Display => $"{Timestamp}  {Level,-5} {Target}  {Message}";
}

public sealed record LogsResponse(
    [property: JsonPropertyName("entries")] IReadOnlyList<LogEntry> Entries,
    [property: JsonPropertyName("next")] ulong Next);

public sealed record AutostartResponse(
    [property: JsonPropertyName("enabled")] bool Enabled,
    [property: JsonPropertyName("detail")] string Detail);

public sealed record LogPathResponse(
    [property: JsonPropertyName("path")] string Path,
    [property: JsonPropertyName("directory")] string Directory,
    [property: JsonPropertyName("exists")] bool Exists);

public sealed record PreviewKey(
    [property: JsonPropertyName("code")] string Code,
    [property: JsonPropertyName("label")] string Label,
    [property: JsonPropertyName("x")] float X,
    [property: JsonPropertyName("y")] float Y,
    [property: JsonPropertyName("w")] float W,
    [property: JsonPropertyName("h")] float H,
    [property: JsonPropertyName("led_upper")] int? LedUpper,
    [property: JsonPropertyName("led_lower")] int? LedLower);

/// <summary>
/// A rendered frame. <see cref="Colors"/> is plane-major:
/// <c>plane * led_count + led</c>, each entry <c>0xRRGGBB</c>.
/// </summary>
public sealed record Preview(
    [property: JsonPropertyName("seq")] ulong Seq,
    [property: JsonPropertyName("planes")] int Planes,
    [property: JsonPropertyName("led_count")] int LedCount,
    [property: JsonPropertyName("colors")] IReadOnlyList<uint> Colors,
    [property: JsonPropertyName("keys")] IReadOnlyList<PreviewKey> Keys,
    [property: JsonPropertyName("width_u")] float WidthU,
    [property: JsonPropertyName("simulated")] bool Simulated)
{
    public uint Color(int plane, int led)
    {
        int index = plane * LedCount + led;
        return index >= 0 && index < Colors.Count ? Colors[index] : 0u;
    }
}

public sealed record SessionInfo(
    [property: JsonPropertyName("product")] string? Product,
    [property: JsonPropertyName("manufacturer")] string? Manufacturer,
    [property: JsonPropertyName("vendor_id")] ushort VendorId,
    [property: JsonPropertyName("product_id")] ushort ProductId,
    [property: JsonPropertyName("usage_page")] ushort UsagePage,
    [property: JsonPropertyName("usage")] ushort Usage,
    [property: JsonPropertyName("protocol_version")] ushort? ProtocolVersion,
    [property: JsonPropertyName("firmware")] string? Firmware,
    [property: JsonPropertyName("firmware_v2")] bool FirmwareV2,
    [property: JsonPropertyName("transport")] string Transport,
    [property: JsonPropertyName("simulated")] bool Simulated);

public sealed record SourceStatus(
    [property: JsonPropertyName("name")] string Name,
    [property: JsonPropertyName("kind")] string Kind,
    [property: JsonPropertyName("available")] bool Available,
    [property: JsonPropertyName("simulated")] bool Simulated,
    [property: JsonPropertyName("reason")] string? Reason,
    [property: JsonPropertyName("detail")] string Detail,
    [property: JsonPropertyName("sample_ms")] float SampleMs,
    [property: JsonPropertyName("samples")] ulong Samples,
    [property: JsonPropertyName("errors")] ulong Errors);

public sealed record SchedulerStats(
    [property: JsonPropertyName("target_hz")] uint TargetHz,
    [property: JsonPropertyName("effective_hz")] uint EffectiveHz,
    [property: JsonPropertyName("frames_due")] ulong FramesDue,
    [property: JsonPropertyName("frames_written")] ulong FramesWritten,
    [property: JsonPropertyName("frames_dropped")] ulong FramesDropped,
    [property: JsonPropertyName("write_cost_us")] float WriteCostUs);

public sealed record Metrics(
    [property: JsonPropertyName("frames")] ulong Frames,
    [property: JsonPropertyName("frames_with_writes")] ulong FramesWithWrites,
    [property: JsonPropertyName("leds_written")] ulong LedsWritten,
    [property: JsonPropertyName("leds_skipped")] ulong LedsSkipped,
    [property: JsonPropertyName("source_errors")] ulong SourceErrors,
    [property: JsonPropertyName("write_errors")] ulong WriteErrors,
    [property: JsonPropertyName("source_ms")] float SourceMs,
    [property: JsonPropertyName("process_ms")] float ProcessMs,
    [property: JsonPropertyName("map_ms")] float MapMs,
    [property: JsonPropertyName("write_ms")] float WriteMs,
    [property: JsonPropertyName("latency_p95_ms")] float LatencyP95Ms,
    [property: JsonPropertyName("fps")] float Fps,
    [property: JsonPropertyName("dropped_frames")] ulong DroppedFrames);

public sealed record TravelLimits(
    [property: JsonPropertyName("travel_max")] float TravelMax,
    [property: JsonPropertyName("travel_min")] float TravelMin,
    [property: JsonPropertyName("travel_step")] float TravelStep,
    [property: JsonPropertyName("rt_max")] float RtMax,
    [property: JsonPropertyName("rt_min")] float RtMin,
    [property: JsonPropertyName("rt_step")] float RtStep);

public sealed record DeadZone(
    [property: JsonPropertyName("top")] float Top,
    [property: JsonPropertyName("bottom")] float Bottom);

public sealed record FeatureBlock(
    [property: JsonPropertyName("rgb_area")] byte RgbArea,
    [property: JsonPropertyName("exchange_wasd")] byte ExchangeWasd,
    [property: JsonPropertyName("mac_mode")] byte MacMode,
    [property: JsonPropertyName("win_lock")] byte WinLock,
    [property: JsonPropertyName("nkro")] byte Nkro,
    [property: JsonPropertyName("key_mode")] byte KeyMode);

public sealed record LightConfig(
    [property: JsonPropertyName("effect")] byte Effect,
    [property: JsonPropertyName("speed")] byte Speed,
    [property: JsonPropertyName("color")] uint Color,
    [property: JsonPropertyName("brightness")] byte Brightness,
    [property: JsonPropertyName("colorful")] bool Colorful);

public sealed record AtkStatus(
    [property: JsonPropertyName("protocol_version")] ushort? ProtocolVersion,
    [property: JsonPropertyName("firmware")] string? Firmware,
    [property: JsonPropertyName("travel")] TravelLimits? Travel,
    [property: JsonPropertyName("dead_zone")] DeadZone? DeadZone,
    [property: JsonPropertyName("feature")] FeatureBlock? Feature,
    [property: JsonPropertyName("report_rate_hz")] uint? ReportRateHz,
    [property: JsonPropertyName("sleep_seconds")] uint? SleepSeconds,
    [property: JsonPropertyName("light")] LightConfig? Light,
    [property: JsonPropertyName("failed_reads")] IReadOnlyList<string> FailedReads);

public sealed record BridgeStatus(
    [property: JsonPropertyName("running")] bool Running,
    [property: JsonPropertyName("simulated")] bool Simulated,
    [property: JsonPropertyName("device_model")] string DeviceModel,
    [property: JsonPropertyName("device_name")] string DeviceName,
    [property: JsonPropertyName("session")] SessionInfo? Session,
    [property: JsonPropertyName("connected")] bool Connected,
    [property: JsonPropertyName("source")] SourceStatus? Source,
    [property: JsonPropertyName("scheduler")] SchedulerStats? Scheduler,
    [property: JsonPropertyName("metrics")] Metrics Metrics,
    [property: JsonPropertyName("atk")] AtkStatus? Atk,
    [property: JsonPropertyName("last_error")] string? LastError,
    [property: JsonPropertyName("preview_seq")] ulong PreviewSeq,
    [property: JsonPropertyName("autostart")] bool Autostart);

public sealed record SessionStats(
    [property: JsonPropertyName("reports_written")] ulong ReportsWritten,
    [property: JsonPropertyName("reports_read")] ulong ReportsRead,
    [property: JsonPropertyName("queries")] ulong Queries,
    [property: JsonPropertyName("write_attempts")] ulong WriteAttempts,
    [property: JsonPropertyName("write_failures")] ulong WriteFailures,
    [property: JsonPropertyName("timeouts")] ulong Timeouts,
    [property: JsonPropertyName("denied")] ulong Denied,
    [property: JsonPropertyName("rate_limited")] ulong RateLimited,
    [property: JsonPropertyName("reconnects")] ulong Reconnects);

public sealed record StatusResponse(
    [property: JsonPropertyName("status")] BridgeStatus Status,
    [property: JsonPropertyName("session_stats")] SessionStats? SessionStats);

public sealed record DeviceEntry(
    [property: JsonPropertyName("model_id")] string ModelId,
    [property: JsonPropertyName("name")] string Name,
    [property: JsonPropertyName("backend")] string Backend,
    [property: JsonPropertyName("simulated")] bool Simulated,
    [property: JsonPropertyName("vendor_id")] ushort VendorId,
    [property: JsonPropertyName("product_id")] ushort ProductId,
    [property: JsonPropertyName("usage_page")] ushort UsagePage,
    [property: JsonPropertyName("usage")] ushort Usage,
    [property: JsonPropertyName("product_string")] string? ProductString,
    [property: JsonPropertyName("hid_path")] string? HidPath,
    [property: JsonPropertyName("matched_by_hint")] bool MatchedByHint)
{
    public string Describe() =>
        Simulated
            ? $"{Name} — simulated, no USB traffic"
            : $"{Name} — {VendorId:x4}:{ProductId:x4} {ProductString ?? "?"}" +
              (MatchedByHint ? " (matched by product string)" : string.Empty);
}
