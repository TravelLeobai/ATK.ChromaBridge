using System.Buffers.Binary;
using System.IO.Pipes;
using System.Text.Json;
using ATK.ChromaBridge.Contracts;

namespace ATK.ChromaBridge.Interop;

/// <summary>
/// The client half of the named-pipe contract.
/// </summary>
/// <remarks>
/// One connection, one request at a time, with a semaphore. The host answers
/// inline on its worker thread, so pipelining would gain nothing and would make
/// the failure modes harder to reason about.
///
/// Every call re-checks the connection: the host is a separate process that the
/// user can kill, and a UI that stops updating without saying why is worse than
/// one that reports "the bridge is not running".
/// </remarks>
public sealed class BridgeClient : IAsyncDisposable
{
    private readonly SemaphoreSlim _gate = new(1, 1);
    private NamedPipeClientStream? _pipe;
    private string _clientName = "ATK.ChromaBridge.App";
    private volatile bool _connected;

    public bool IsConnected => _connected;

    public string? LastHostVersion { get; private set; }

    public string? LastError { get; private set; }

    /// <summary>Connect, retrying for a short window while the host starts.</summary>
    public async Task<bool> ConnectAsync(TimeSpan timeout, CancellationToken token = default)
    {
        if (_connected)
        {
            return true;
        }

        var deadline = DateTime.UtcNow + timeout;
        Exception? last = null;
        while (DateTime.UtcNow < deadline && !token.IsCancellationRequested)
        {
            try
            {
                var pipe = new NamedPipeClientStream(
                    ".",
                    "ATK.ChromaBridge.v1",
                    PipeDirection.InOut,
                    PipeOptions.Asynchronous);

                await pipe.ConnectAsync(250, token).ConfigureAwait(false);
                _pipe = pipe;
                _connected = true;
                LastError = null;

                var hello = await SendAsync<HelloResponse>(
                    HelloRequest.Create(_clientName),
                    JsonOptions.Hello,
                    token).ConfigureAwait(false);
                LastHostVersion = hello?.HostVersion;
                return true;
            }
            catch (Exception error) when (error is TimeoutException or IOException or OperationCanceledException)
            {
                last = error;
                await Task.Delay(150, token).ConfigureAwait(false);
            }
        }

        LastError = last?.Message ?? "the host did not accept a connection";
        return false;
    }

    public void Disconnect()
    {
        _connected = false;
        _pipe?.Dispose();
        _pipe = null;
    }

    public Task<BridgeStatus?> StatusAsync(CancellationToken token = default) =>
        SendAsync<StatusResponse>(HelloCommand.Status, JsonOptions.Status, token)
            .ContinueWith(t => t.Result?.Status, token, TaskContinuationOptions.OnlyOnRanToCompletion, TaskScheduler.Default);

    public async Task<StatusResponse?> StatusWithStatsAsync(CancellationToken token = default) =>
        await SendAsync<StatusResponse>(HelloCommand.Status, JsonOptions.Status, token).ConfigureAwait(false);

    public Task<Preview?> PreviewAsync(CancellationToken token = default) =>
        SendAsync<Preview>(HelloCommand.Preview, JsonOptions.Preview, token);

    public async Task<string?> SettingsJsonAsync(CancellationToken token = default)
    {
        var response = await SendAsync<JsonElement?>(
            HelloCommand.Settings,
            JsonOptions.Envelope,
            token).ConfigureAwait(false);
        return response is { } element && element.TryGetProperty("json", out var json)
            ? json.GetString()
            : null;
    }

    public Task<string?> ApplySettingsAsync(string settingsJson, CancellationToken token = default) =>
        SendCommandAsync<ApplySettingsRequest>(new ApplySettingsRequest(settingsJson), token);

    public Task<string?> SelectDeviceAsync(string backend, string modelId, string? hidPath, CancellationToken token = default) =>
        SendCommandAsync<SelectDeviceRequest>(new SelectDeviceRequest(backend, modelId, hidPath), token);

    public Task<string?> SetPausedAsync(bool paused, CancellationToken token = default) =>
        SendCommandAsync<SetPausedRequest>(new SetPausedRequest(paused), token);

    public Task<string?> SetSourceAsync(string kind, CancellationToken token = default) =>
        SendCommandAsync<SetSourceRequest>(new SetSourceRequest(kind), token);

    public Task<string?> RefreshDeviceStatusAsync(CancellationToken token = default) =>
        SendCommandAsync<HelloCommand>(HelloCommand.RefreshDeviceStatus, token);

    public Task<string?> ReleaseAsync(CancellationToken token = default) =>
        SendCommandAsync<HelloCommand>(HelloCommand.Release, token);

    public Task<string?> CaptureBaselineAsync(CancellationToken token = default) =>
        SendCommandAsync<HelloCommand>(HelloCommand.CaptureBaseline, token);

    public Task<string?> MockDisconnectAsync(ulong reconnectAfterMs, CancellationToken token = default) =>
        SendCommandAsync<MockDisconnectRequest>(new MockDisconnectRequest(reconnectAfterMs), token);

    public async Task<IReadOnlyList<DeviceEntry>> ScanAsync(CancellationToken token = default)
    {
        var response = await SendAsync<JsonElement?>(
            HelloCommand.Scan,
            JsonOptions.Envelope,
            token).ConfigureAwait(false);
        if (response is not { } element || !element.TryGetProperty("devices", out var devices))
        {
            return Array.Empty<DeviceEntry>();
        }

        return JsonSerializer.Deserialize<IReadOnlyList<DeviceEntry>>(devices.GetRawText(), JsonOptions.Status)
               ?? Array.Empty<DeviceEntry>();
    }

    /// <summary>Tail the host's log ring. Pass the returned marker back next time.</summary>
    public async Task<LogsResponse?> LogsAsync(ulong since, CancellationToken token = default)
    {
        var response = await SendAsync<JsonElement?>(
            new LogsRequest(since),
            JsonOptions.Envelope,
            token).ConfigureAwait(false);

        if (response is not { } element)
        {
            return null;
        }

        return JsonSerializer.Deserialize<LogsResponse>(element.GetRawText(), JsonOptions.Status);
    }

    /// <summary>Read or change whether the host starts with the session.</summary>
    public async Task<AutostartResponse?> SetAutostartAsync(bool enabled, CancellationToken token = default)
    {
        var response = await SendAsync<JsonElement?>(
            new SetAutostartRequest(enabled),
            JsonOptions.Envelope,
            token).ConfigureAwait(false);

        if (response is not { } element)
        {
            return null;
        }

        return JsonSerializer.Deserialize<AutostartResponse>(element.GetRawText(), JsonOptions.Status);
    }

    public async Task<LogPathResponse?> LogPathAsync(CancellationToken token = default)
    {
        var response = await SendAsync<JsonElement?>(
            HelloCommand.LogPath,
            JsonOptions.Envelope,
            token).ConfigureAwait(false);

        if (response is not { } element)
        {
            return null;
        }

        return JsonSerializer.Deserialize<LogPathResponse>(element.GetRawText(), JsonOptions.Status);
    }

    public async Task<string?> DiagnosticsAsync(CancellationToken token = default)
    {
        var response = await SendAsync<JsonElement?>(
            HelloCommand.Diagnostics,
            JsonOptions.Envelope,
            token).ConfigureAwait(false);
        return response is { } element && element.TryGetProperty("json", out var json)
            ? json.GetString()
            : null;
    }

    /// <summary>
    /// Chroma / LampArray / driver facts, or <c>null</c> when this host does not
    /// report them.
    /// </summary>
    /// <remarks>
    /// A host that predates the op answers with an error, and one that has the op
    /// but cannot answer may omit fields; both end up as <c>null</c> here rather
    /// than as a made-up value, and the UI renders "unknown — not reported".
    /// </remarks>
    public async Task<ChromaAccessResponse?> ChromaAccessAsync(CancellationToken token = default)
    {
        var response = await SendAsync<JsonElement?>(
            HelloCommand.ChromaAccess,
            JsonOptions.Envelope,
            token).ConfigureAwait(false);

        if (response is not { } element)
        {
            return null;
        }

        if (element.TryGetProperty("op", out var op) &&
            string.Equals(op.GetString(), Ipc.Ops.Error, StringComparison.Ordinal))
        {
            LastError = element.TryGetProperty("message", out var message)
                ? message.GetString()
                : "the host refused the Chroma access request";
            return null;
        }

        var parsed = JsonSerializer.Deserialize<ChromaAccessResponse>(
            element.GetRawText(),
            JsonOptions.Status);

        if (parsed is null)
        {
            LastError = "the host sent a Chroma access reply this app cannot read";
        }

        return parsed;
    }

    public Task<string?> SetVirtualDeviceAsync(bool enabled, CancellationToken token = default) =>
        SendCommandAsync<SetVirtualDeviceRequest>(new SetVirtualDeviceRequest(enabled), token);

    public Task<string?> SetTopologyAsync(string topology, CancellationToken token = default) =>
        SendCommandAsync<SetTopologyRequest>(new SetTopologyRequest(topology), token);

    public async Task ShutdownAsync(CancellationToken token = default)
    {
        try
        {
            await SendCommandAsync<HelloCommand>(HelloCommand.Shutdown, token).ConfigureAwait(false);
        }
        catch (Exception)
        {
            // The host exits mid-reply by design; nothing to report.
        }
        Disconnect();
    }

    /// <summary>
    /// Send a command object and report the host's error text, if any.
    /// </summary>
    /// <remarks>
    /// <c>where T : class</c> is load-bearing, not decoration: it is what makes
    /// "the request" a non-null reference type, so serialising it cannot be a
    /// null dereference and the compiler no longer has to guess. Without the
    /// constraint an unconstrained <c>T</c> admits a nullable value type and
    /// every call site inherits that doubt.
    /// </remarks>
    private async Task<string?> SendCommandAsync<T>(T request, CancellationToken token)
        where T : class
    {
        var response = await SendAsync<JsonElement?>(request, JsonOptions.Envelope, token).ConfigureAwait(false);
        if (response is not { } element)
        {
            return LastError;
        }

        var op = element.TryGetProperty("op", out var opElement) ? opElement.GetString() : null;
        if (op == Ipc.Ops.Error && element.TryGetProperty("message", out var message))
        {
            LastError = message.GetString();
            return LastError;
        }

        LastError = null;
        return null;
    }

    private async Task<T?> SendAsync<T>(object request, JsonSerializerOptions options, CancellationToken token)
    {
        await _gate.WaitAsync(token).ConfigureAwait(false);
        try
        {
            if (!_connected || _pipe is null)
            {
                LastError = "not connected to the bridge host";
                return default;
            }

            byte[] body = JsonSerializer.SerializeToUtf8Bytes(request, request.GetType(), JsonOptions.Wire);
            if (body.Length > Ipc.MaxMessage)
            {
                LastError = "the request exceeded the message limit";
                return default;
            }

            var header = new byte[4];
            BinaryPrimitives.WriteUInt32LittleEndian(header, (uint)body.Length);
            await _pipe.WriteAsync(header, token).ConfigureAwait(false);
            await _pipe.WriteAsync(body, token).ConfigureAwait(false);
            await _pipe.FlushAsync(token).ConfigureAwait(false);

            await _pipe.ReadExactlyAsync(header, token).ConfigureAwait(false);
            int length = (int)BinaryPrimitives.ReadUInt32LittleEndian(header);
            if (length <= 0 || length > Ipc.MaxMessage)
            {
                LastError = $"the host declared an implausible message length ({length})";
                Disconnect();
                return default;
            }

            var payload = new byte[length];
            await _pipe.ReadExactlyAsync(payload, token).ConfigureAwait(false);

            if (typeof(T) == typeof(JsonElement?))
            {
                using var document = JsonDocument.Parse(payload);
                // Clone() returns a JsonElement — a struct that is never null —
                // so boxing it as `object` (not `object?`) states the fact the
                // caller relies on: a parsed envelope is always a value.
                return (T)(object)document.RootElement.Clone();
            }

            return JsonSerializer.Deserialize<T>(payload, options);
        }
        catch (Exception error) when (error is IOException or EndOfStreamException or ObjectDisposedException)
        {
            LastError = $"the connection to the bridge host was lost: {error.Message}";
            Disconnect();
            return default;
        }
        catch (JsonException error)
        {
            LastError = $"the host sent something this app cannot read: {error.Message}";
            return default;
        }
        finally
        {
            _gate.Release();
        }
    }

    public async ValueTask DisposeAsync()
    {
        Disconnect();
        _gate.Dispose();
        await Task.CompletedTask.ConfigureAwait(false);
    }
}

internal static class JsonOptions
{
    internal static readonly JsonSerializerOptions Wire = new(JsonSerializerDefaults.Web)
    {
        PropertyNameCaseInsensitive = true,
    };

    internal static readonly JsonSerializerOptions Envelope = new(JsonSerializerDefaults.Web);

    internal static readonly JsonSerializerOptions Hello = new(JsonSerializerDefaults.Web);

    internal static readonly JsonSerializerOptions Status = new(JsonSerializerDefaults.Web)
    {
        PropertyNameCaseInsensitive = true,
    };

    internal static readonly JsonSerializerOptions Preview = new(JsonSerializerDefaults.Web)
    {
        PropertyNameCaseInsensitive = true,
    };
}
