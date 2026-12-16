// V3 Desktop Async Probe — C-line positive control (ChatGPT 2026-12-16 final offline directive).
//
// Replicates the Microsoft official LampArray sample's call chain in a plain desktop
// console (CsWinRT via the Windows SDK TFM; NO UWP workload / Visual Studio install):
//   LampArray.GetDeviceSelector() -> DeviceInformation.CreateWatcher() -> true async/await
//   LampArray.FromIdAsync() -> read LampCount / BoundingBox.
//
// Independent contrast to the Rust V1 (implicit-MTA main thread + blocking join) and V2
// (explicit MTA + join): different language AND different async implementation (await, no
// blocking join). It is NOT a full substitute for the official UWP sample (no UWP app
// identity / runtime), but isolates whether a hang is Rust-projection-specific vs systemic.
//
// Logs device id, thread apartment, HRESULT, elapsed, result; process-level watchdog timeout.

using System.Collections.Concurrent;
using System.Diagnostics;
using Windows.Devices.Enumeration;
using Windows.Devices.Lights;

internal static class Program
{
    private static readonly Stopwatch Sw = Stopwatch.StartNew();
    private static void Log(string s) => Console.WriteLine($"[{Sw.Elapsed.TotalSeconds,8:F3}s] {s}");

    private static async Task<int> Main(string[] args)
    {
        int timeoutSec = 60;
        for (int i = 0; i < args.Length - 1; i++)
            if (args[i] == "--timeout" && int.TryParse(args[i + 1], out var t)) timeoutSec = t;

        Log("V3 Desktop Async Probe start (CsWinRT, await-based)");
        Log($"process-level watchdog timeout = {timeoutSec}s");
        Log($"main thread apartment = {Thread.CurrentThread.GetApartmentState()}");

        // Watchdog: force-exit if the async path never completes (a hung await would
        // otherwise block forever). Environment.Exit terminates all threads.
        var done = new ManualResetEventSlim(false);
        var watchdog = new Thread(() =>
        {
            if (!done.Wait(TimeSpan.FromSeconds(timeoutSec)))
            {
                Log($"PROCESS TIMEOUT after {timeoutSec}s — async path did not finish; forcing exit(2)");
                Environment.Exit(2);
            }
        }) { IsBackground = true };
        watchdog.Start();

        int exit = 0;
        try
        {
            exit = await ProbeAsync(timeoutSec);
        }
        catch (Exception ex)
        {
            Log($"probe exception: {ex.GetType().Name} HRESULT=0x{ex.HResult:X8} {ex.Message}");
            exit = 1;
        }
        done.Set();
        Log($"probe finished exit={exit}");
        return exit;
    }

    private static async Task<int> ProbeAsync(int timeoutSec)
    {
        Log("GetDeviceSelector invoking");
        string selector = LampArray.GetDeviceSelector();
        Log($"selector={selector}");
        Log($"apartment after GetDeviceSelector = {Thread.CurrentThread.GetApartmentState()}");

        // Official pattern: CreateWatcher + Added/EnumerationCompleted, then await FromIdAsync.
        var ids = new ConcurrentQueue<string>();
        var enumCompleted = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        Log("DeviceInformation.CreateWatcher invoking");
        DeviceWatcher watcher = DeviceInformation.CreateWatcher(selector);
        watcher.Added += (w, info) =>
        {
            Log($"watcher Added: id={info.Id}");
            ids.Enqueue(info.Id);
        };
        watcher.EnumerationCompleted += (w, _) =>
        {
            Log("watcher EnumerationCompleted");
            enumCompleted.TrySetResult(true);
        };
        watcher.Stopped += (w, _) => Log("watcher Stopped");
        watcher.Start();
        Log("watcher started; awaiting EnumerationCompleted");

        var enumTask = enumCompleted.Task;
        var delay = Task.Delay(TimeSpan.FromSeconds(Math.Min(timeoutSec, 30)));
        if (await Task.WhenAny(enumTask, delay) == delay)
            Log("EnumerationCompleted not seen within window; proceeding with FindAllAsync cross-check");
        else
            await enumTask;

        // Cross-check enumeration with FindAllAsync (await, not blocking join).
        Log("FindAllAsync (await) invoking");
        var swFind = Stopwatch.StartNew();
        DeviceInformationCollection all = await DeviceInformation.FindAllAsync(selector);
        Log($"FindAllAsync completed elapsed_ms={swFind.ElapsedMilliseconds} count={all.Count}");
        foreach (var info in all)
            if (!ids.Contains(info.Id)) ids.Enqueue(info.Id);

        int opened = 0, nulls = 0;
        int index = 0;
        while (ids.TryDequeue(out string? id))
        {
            Log($"[{index}] FromIdAsync (await) invoking id={id}");
            var sw = Stopwatch.StartNew();
            LampArray? lamp = await LampArray.FromIdAsync(id);
            if (lamp is null)
            {
                nulls++;
                Log($"[{index}] FromIdAsync returned NULL elapsed_ms={sw.ElapsedMilliseconds} (init failure, not a hang)");
            }
            else
            {
                opened++;
                Log($"[{index}] FromIdAsync completed elapsed_ms={sw.ElapsedMilliseconds}");
                try
                {
                    int count = lamp.LampCount;
                    var kind = lamp.LampArrayKind;
                    var bb = lamp.BoundingBox;
                    var interval = lamp.MinUpdateInterval;
                    Log($"[{index}] properties: lamp_count={count} kind={kind} boundingBox={bb} minUpdateInterval={interval}");
                }
                catch (Exception ex)
                {
                    Log($"[{index}] property read failed HRESULT=0x{ex.HResult:X8} {ex.Message}");
                }
            }
            index++;
        }
        try { watcher.Stop(); } catch { /* ignore */ }
        Log($"summary: devices={index} opened={opened} nulls={nulls}");
        return 0;
    }
}