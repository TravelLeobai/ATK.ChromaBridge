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

        /// <summary>Chroma / LampArray / virtual-driver facts. Read-only.</summary>
        public const string ChromaAccess = "chroma-access";

        /// <summary>Advertise or withdraw the virtual LampArray device.</summary>
        public const string SetVirtualDevice = "set-virtual-device";

        /// <summary>Choose which LampArray shape is advertised.</summary>
        public const string SetTopology = "set-topology";
    }

    /// <summary>
    /// The two LampArray shapes, named exactly as the host's
    /// <c>TopologyKind</c> serialises them (<c>Keyboard63</c> → "keyboard63").
    /// </summary>
    /// <remarks>
    /// The UI normalises on the way in — dashes and case are ignored — so a
    /// host that spells these "keyboard-63" still round-trips.
    /// </remarks>
    public static class Topologies
    {
        public const string Keyboard63 = "keyboard63";
        public const string DualLed126 = "dual-led126";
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
    public static readonly HelloCommand ChromaAccess = new(Ipc.Ops.ChromaAccess);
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
    [property: JsonPropertyName("device_model")] string? DeviceModel,
    [property: JsonPropertyName("device_name")] string? DeviceName,
    [property: JsonPropertyName("session")] SessionInfo? Session,
    [property: JsonPropertyName("connected")] bool Connected,
    [property: JsonPropertyName("source")] SourceStatus? Source,
    [property: JsonPropertyName("scheduler")] SchedulerStats? Scheduler,
    // Nullable because a partial reply would otherwise deserialise to a null
    // record and the first metric read would throw. A missing block is now a
    // zeroed block the UI can show as "not reported".
    [property: JsonPropertyName("metrics")] Metrics? Metrics,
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
    // Nullable: a reply without a status block is a host that answered nothing,
    // not a reason for the UI to throw.
    [property: JsonPropertyName("status")] BridgeStatus? Status,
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

// ---------------------------------------------------------------------------
// Chroma access
// ---------------------------------------------------------------------------
//
// A separate request rather than more fields on `BridgeStatus`, for two
// reasons. The host answers `status` every 600 ms and every field there is on
// the lighting path; these facts come from services, the registry, device
// enumeration and a signature check, which cost far more than a frame and
// cannot change at frame rate. And a host that predates this op can still
// answer `status` and fail this one, which lets the UI say "unknown — the host
// did not report it" instead of inventing a value.
//
// Every field is nullable on purpose: a host under construction may send
// nothing, an error, a partial object, or a complete one. The UI maps null to
// "not reported". It never maps null to false, because "no LampArray found"
// and "nobody looked" are different statements and the difference is the whole
// point of the page that shows them.
//
// Request:  { "op": "chroma-access" }
// Response: { "op": "chroma-access", "supported": true, "access": { ... } }
//           { "op": "error", "message": "..." }   ← an older host

/// <summary>Razer's Chroma stack: installed is not the same fact as running.</summary>
public sealed record ChromaServiceStatus(
    [property: JsonPropertyName("running")] bool? Running,
    [property: JsonPropertyName("state")] string? State,
    [property: JsonPropertyName("sdk_installed")] bool? SdkInstalled,
    [property: JsonPropertyName("service_name")] string? ServiceName,
    [property: JsonPropertyName("sdk_path")] string? SdkPath,
    [property: JsonPropertyName("detail")] string? Detail);

/// <summary>LampArray devices Windows already knows about on this machine.</summary>
public sealed record LampArrayStatus(
    [property: JsonPropertyName("present")] bool? Present,
    [property: JsonPropertyName("count")] int? Count,
    [property: JsonPropertyName("devices")] IReadOnlyList<string>? Devices,
    [property: JsonPropertyName("detail")] string? Detail);

/// <summary>The LampArray this bridge would advertise, and whether it may.</summary>
public sealed record VirtualLampArrayStatus(
    [property: JsonPropertyName("enabled")] bool? Enabled,
    [property: JsonPropertyName("topology")] string? Topology,
    [property: JsonPropertyName("advertised")] bool? Advertised,
    [property: JsonPropertyName("ready")] bool? Ready,
    [property: JsonPropertyName("blocked_reason")] string? BlockedReason,
    [property: JsonPropertyName("detail")] string? Detail);

/// <summary>
/// The virtual HID driver: not installed, installed, or installed and loaded.
/// </summary>
public sealed record VirtualDriverStatus(
    [property: JsonPropertyName("state")] string? State,
    [property: JsonPropertyName("installed")] bool? Installed,
    [property: JsonPropertyName("loaded")] bool? Loaded,
    [property: JsonPropertyName("signed")] bool? Signed,
    [property: JsonPropertyName("signature")] string? Signature,
    [property: JsonPropertyName("version")] string? Version,
    [property: JsonPropertyName("path")] string? Path,
    [property: JsonPropertyName("detail")] string? Detail);

/// <summary>
/// Whether Chroma Studio has actually enumerated this bridge.
/// </summary>
/// <remarks>
/// Three states, and the default is the first: "unverified" means nobody has
/// looked, "pending" means the bridge is advertised and a human is about to
/// check, "confirmed" means a human saw it appear. Nothing flips this to
/// confirmed on its own.
/// </remarks>
public sealed record StudioLinkStatus(
    [property: JsonPropertyName("state")] string? State,
    [property: JsonPropertyName("evidence")] string? Evidence,
    [property: JsonPropertyName("detail")] string? Detail,
    [property: JsonPropertyName("last_checked_unix_ms")] ulong? LastCheckedUnixMs);

/// <summary>One line of the native-link verification list.</summary>
/// <remarks>
/// <see cref="Evidence"/> is "auto" or "user": who is making the claim. A check
/// the bridge can perform itself is auto; anything a human asserted is user and
/// carries that label in the UI.
/// </remarks>
public sealed record VerificationItem(
    [property: JsonPropertyName("id")] string? Id,
    [property: JsonPropertyName("label")] string? Label,
    [property: JsonPropertyName("state")] string? State,
    [property: JsonPropertyName("evidence")] string? Evidence,
    [property: JsonPropertyName("detail")] string? Detail);

public sealed record ChromaAccessStatus(
    [property: JsonPropertyName("razer_service")] ChromaServiceStatus? RazerService,
    [property: JsonPropertyName("lamparray")] LampArrayStatus? LampArray,
    [property: JsonPropertyName("virtual_device")] VirtualLampArrayStatus? VirtualDevice,
    [property: JsonPropertyName("driver")] VirtualDriverStatus? Driver,
    [property: JsonPropertyName("studio")] StudioLinkStatus? Studio,
    [property: JsonPropertyName("verification")] IReadOnlyList<VerificationItem>? Verification,
    [property: JsonPropertyName("topologies")] IReadOnlyList<string>? Topologies);

public sealed record ChromaAccessResponse(
    [property: JsonPropertyName("supported")] bool? Supported,
    [property: JsonPropertyName("unavailable")] string? Unavailable,
    [property: JsonPropertyName("access")] ChromaAccessStatus? Access);

public sealed record SetVirtualDeviceRequest(
    [property: JsonPropertyName("op")] string Op,
    [property: JsonPropertyName("enabled")] bool Enabled)
{
    public SetVirtualDeviceRequest(bool enabled) : this(Ipc.Ops.SetVirtualDevice, enabled) { }
}

public sealed record SetTopologyRequest(
    [property: JsonPropertyName("op")] string Op,
    [property: JsonPropertyName("topology")] string Topology)
{
    public SetTopologyRequest(string topology) : this(Ipc.Ops.SetTopology, topology) { }
}
