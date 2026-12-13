using ATK.ChromaBridge.App;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.Win32;
using System.Text.Json.Nodes;

namespace ATK.ChromaBridge.App.Pages;

public sealed partial class SettingsPage : Page
{
    private const string RunKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
    private const string RunValue = "ATK.ChromaBridge.Host";

    private BridgeService Service => App.Bridge;
    private JsonNode? _document;
    private bool _loading;

    public SettingsPage()
    {
        InitializeComponent();
        Loaded += async (_, _) =>
        {
            await ReloadAsync();
            VersionText.Text = $"host {Service.HostVersion} · protocol v1 · unpackaged WinUI 3";
        };
    }

    private async Task ReloadAsync()
    {
        string? json = await Service.SettingsJsonAsync();
        if (string.IsNullOrEmpty(json))
        {
            Show("无法读取设置。后台进程可能未运行。", InfoBarSeverity.Error);
            return;
        }

        _loading = true;
        try
        {
            _document = SettingsDocument.Parse(json);
            LaunchAtLoginSwitch.IsOn = ReadBool("general.launch_at_login", false);
            CloseToTraySwitch.IsOn = ReadBool("general.close_to_tray", true);
            ReleaseOnExitSwitch.IsOn = ReadBool("general.release_on_exit", true);
            AutoReconnectSwitch.IsOn = ReadBool("device.auto_reconnect", true);
            ExperimentalSwitch.IsOn = ReadBool("general.experimental", false);

            string level = ReadString("general.log_level") ?? "info";
            foreach (var item in LogLevelChoice.Items)
            {
                if (item is ComboBoxItem entry && Equals(entry.Tag, level))
                {
                    LogLevelChoice.SelectedItem = entry;
                    break;
                }
            }
        }
        finally
        {
            _loading = false;
        }
    }

    private async void Toggle_Changed(object sender, RoutedEventArgs e)
    {
        if (_loading || _document is null)
        {
            return;
        }

        SettingsDocument.SetBool(_document, "general.launch_at_login", LaunchAtLoginSwitch.IsOn);
        SettingsDocument.SetBool(_document, "general.close_to_tray", CloseToTraySwitch.IsOn);
        SettingsDocument.SetBool(_document, "general.release_on_exit", ReleaseOnExitSwitch.IsOn);
        SettingsDocument.SetBool(_document, "device.auto_reconnect", AutoReconnectSwitch.IsOn);
        SettingsDocument.SetBool(_document, "general.experimental", ExperimentalSwitch.IsOn);

        string? error = await Service.ApplySettingsAsync(SettingsDocument.ToJson(_document));
        if (error is not null)
        {
            Show(error, InfoBarSeverity.Error);
            return;
        }

        ApplyRunKey(LaunchAtLoginSwitch.IsOn);
        Show("设置已保存。", InfoBarSeverity.Success);
    }

    private async void LogLevel_Changed(object sender, SelectionChangedEventArgs e)
    {
        if (_loading || _document is null)
        {
            return;
        }
        if (LogLevelChoice.SelectedItem is ComboBoxItem { Tag: string level })
        {
            SettingsDocument.SetString(_document, "general.log_level", level);
            string? error = await Service.ApplySettingsAsync(SettingsDocument.ToJson(_document));
            Show(error ?? $"日志级别改为 {level}。", error is null ? InfoBarSeverity.Success : InfoBarSeverity.Error);
        }
    }

    private async void Reset_Click(object sender, RoutedEventArgs e)
    {
        var dialog = new ContentDialog
        {
            XamlRoot = XamlRoot,
            Title = "Reset settings?",
            Content = "设置会回到默认值（模拟设备 + 测试图案）。设备定义不受影响。",
            PrimaryButtonText = "Reset",
            CloseButtonText = "Cancel",
            DefaultButton = ContentDialogButton.Close,
        };

        if (await dialog.ShowAsync() != ContentDialogResult.Primary)
        {
            return;
        }

        // The host rebuilds defaults from an empty document; sending the shape
        // it expects is safer than deleting the file behind its back.
        var defaults = new JsonObject
        {
            ["schema"] = 1,
            ["device"] = new JsonObject
            {
                ["backend"] = "simulated",
                ["model_id"] = "velota-fuzzy63-v2-mock",
                ["hid_path"] = null,
                ["auto_reconnect"] = true,
            },
            ["source"] = new JsonObject
            {
                ["kind"] = "test-pattern",
                ["static_color"] = 0x3d7bff,
                ["monitor"] = 0,
                ["region"] = new JsonObject { ["x"] = 0.0, ["y"] = 0.0, ["w"] = 1.0, ["h"] = 1.0 },
                ["mapping"] = new JsonObject
                {
                    ["kind"] = "grid",
                    ["region"] = new JsonObject { ["x"] = 0.0, ["y"] = 0.0, ["w"] = 1.0, ["h"] = 1.0 },
                    ["margin"] = 0.02,
                },
                ["stale_after_ms"] = 500,
            },
            ["lighting"] = new JsonObject
            {
                ["target_fps"] = "fps30",
                ["dual_led"] = "same-color",
                ["write_budget"] = 24,
                ["full_frame"] = false,
                ["enabled"] = true,
                ["color"] = new JsonObject
                {
                    ["brightness"] = 1.0,
                    ["saturation"] = 1.0,
                    ["gamma"] = 1.0,
                    ["dark_boost"] = 0.0,
                    ["smoothing"] = 0.0,
                    ["max_level"] = 255,
                },
            },
            ["general"] = new JsonObject
            {
                ["launch_at_login"] = false,
                ["start_minimized"] = false,
                ["close_to_tray"] = true,
                ["release_on_exit"] = true,
                ["disable_native_effect"] = false,
                ["log_level"] = "info",
                ["experimental"] = false,
                ["allow_non_lighting_writes"] = false,
            },
            ["diagnostics"] = new JsonObject { ["record_traffic"] = false, ["recording_dir"] = null },
        };

        string? error = await Service.ApplySettingsAsync(SettingsDocument.ToJson(defaults));
        Show(error ?? "设置已重置。", error is null ? InfoBarSeverity.Success : InfoBarSeverity.Error);
        await ReloadAsync();
    }

    private async void Reload_Click(object sender, RoutedEventArgs e) => await ReloadAsync();

    /// <summary>
    /// Mirror the autostart preference into the per-user Run key.
    /// </summary>
    /// <remarks>
    /// The host is the process that must survive, not this window: it owns the
    /// lighting and the tray icon.
    /// </remarks>
    private void ApplyRunKey(bool enabled)
    {
        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(RunKey, writable: true);
            if (key is null)
            {
                return;
            }

            if (!enabled)
            {
                key.DeleteValue(RunValue, throwOnMissingValue: false);
                return;
            }

            string? host = FindHost();
            if (host is not null)
            {
                key.SetValue(RunValue, $"\"{host}\"");
            }
        }
        catch (Exception error)
        {
            Show($"无法写入自启项：{error.Message}", InfoBarSeverity.Warning);
        }
    }

    private static string? FindHost()
    {
        string beside = Path.Combine(AppContext.BaseDirectory, "atkbridge-host.exe");
        if (File.Exists(beside))
        {
            return beside;
        }

        var directory = new DirectoryInfo(AppContext.BaseDirectory);
        for (int depth = 0; depth < 6 && directory is not null; depth++)
        {
            string candidate = Path.Combine(directory.FullName, "native", "target", "release", "atkbridge-host.exe");
            if (File.Exists(candidate))
            {
                return candidate;
            }
            directory = directory.Parent;
        }
        return null;
    }

    private bool ReadBool(string path, bool fallback)
    {
        JsonNode? current = _document;
        foreach (string segment in path.Split('.'))
        {
            if (current is not JsonObject obj || !obj.TryGetPropertyValue(segment, out JsonNode? next))
            {
                return fallback;
            }
            current = next;
        }
        return current is JsonValue value && value.TryGetValue<bool>(out bool flag) ? flag : fallback;
    }

    private string? ReadString(string path)
    {
        JsonNode? current = _document;
        foreach (string segment in path.Split('.'))
        {
            if (current is not JsonObject obj || !obj.TryGetPropertyValue(segment, out JsonNode? next))
            {
                return null;
            }
            current = next;
        }
        return current is JsonValue value && value.TryGetValue<string>(out string? text) ? text : null;
    }

    private void Show(string message, InfoBarSeverity severity)
    {
        StatusBar.Message = message;
        StatusBar.Severity = severity;
        StatusBar.IsOpen = true;
    }
}
