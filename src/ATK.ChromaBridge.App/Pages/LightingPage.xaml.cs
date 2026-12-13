using ATK.ChromaBridge.App;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using System.Globalization;
using System.Text.Json.Nodes;

namespace ATK.ChromaBridge.App.Pages;

public sealed partial class LightingPage : Page
{
    private BridgeService Service => App.Bridge;
    private JsonNode? _document;
    private bool _loading;

    public LightingPage()
    {
        InitializeComponent();
        Loaded += async (_, _) => await ReloadAsync();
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

            SelectByTag(SourceChoice, ReadString(_document, "source.kind"));
            SelectByTag(FpsChoice, ReadString(_document, "lighting.target_fps"));
            SelectByTag(DualLedChoice, ReadString(_document, "lighting.dual_led"));

            BrightnessSlider.Value = ReadNumber(_document, "lighting.color.brightness", 1.0);
            SaturationSlider.Value = ReadNumber(_document, "lighting.color.saturation", 1.0);
            GammaSlider.Value = ReadNumber(_document, "lighting.color.gamma", 1.0);
            DarkBoostSlider.Value = ReadNumber(_document, "lighting.color.dark_boost", 0.0);
            SmoothingSlider.Value = ReadNumber(_document, "lighting.color.smoothing", 0.0);
            BudgetSlider.Value = ReadNumber(_document, "lighting.write_budget", 24);
            EnableSwitch.IsOn = ReadBool(_document, "lighting.enabled", true);

            UpdateReadouts();
        }
        finally
        {
            _loading = false;
        }

        // Loading pushed values into the controls, which raises their change
        // events. Nothing the user did, so nothing is unsaved.
        SetDirty(false);
    }

    /// <summary>
    /// Show whether the panel is ahead of the host.
    /// </summary>
    /// <remarks>
    /// The page writes nothing until Apply, so a changed slider that nobody
    /// applied is a real state the user has to be able to see.
    /// </remarks>
    private void SetDirty(bool dirty)
    {
        DirtyText.Text = dirty
            ? "有未应用的改动 / Unsaved changes — 点 Apply 才会写入后台"
            : string.Empty;
        DirtyText.Visibility = dirty ? Visibility.Visible : Visibility.Collapsed;
    }

    private void UpdateReadouts()
    {
        BrightnessText.Text = BrightnessSlider.Value.ToString("0.00", CultureInfo.CurrentCulture);
        SaturationText.Text = SaturationSlider.Value.ToString("0.00", CultureInfo.CurrentCulture);
        GammaText.Text = GammaSlider.Value.ToString("0.00", CultureInfo.CurrentCulture);
        DarkBoostText.Text = DarkBoostSlider.Value.ToString("0.00", CultureInfo.CurrentCulture);
        SmoothingText.Text = SmoothingSlider.Value.ToString("0.00", CultureInfo.CurrentCulture);
        BudgetText.Text = ((int)BudgetSlider.Value).ToString(CultureInfo.CurrentCulture);

        // The honest statement of why the budget exists.
        double perFrameMs = BudgetSlider.Value * 0.9;
        double ceilingFps = perFrameMs <= 0 ? 0 : 1000.0 / perFrameMs;
        BudgetNote.Text =
            $"协议每颗 LED 需要一个 32 字节报文，没有整帧写入命令。按模拟链路 0.9 ms/报文估算，" +
            $"{BudgetSlider.Value:0} 颗/帧 的上限约为 {ceilingFps:0} FPS；真实键盘到手后需实测替换该估算值。";

        SourceNote.Text = SourceChoice.SelectedItem is RadioButton { Tag: string tag }
            ? tag switch
            {
                "chroma" => "读取 Chroma 4.x 共享内存环。这是逆向得到的通道，读到的是「应用程序请求渲染」的帧，不是 Synapse 自身合成结果。",
                "screen" => "本地屏幕采集。若 GPU 采集不可用，会退化为模拟采样器，并在设备页与概览页明确标注。",
                "static" => "单一颜色，用于确认写入链路。",
                "test-pattern" => "生成的动画，用于验证整条管线而不需要屏幕或键盘。",
                _ => "停止输出；键盘保留自身固件灯效。",
            }
            : string.Empty;
    }

    // Every handler below starts with the same guard: while ReloadAsync is
    // pushing host values into the controls, the change events it causes are
    // not user edits. Without the guard the panel would announce "unsaved
    // changes" the moment it opened.
    private void Source_Changed(object sender, SelectionChangedEventArgs e)
    {
        if (_loading)
        {
            return;
        }
        UpdateReadouts();
        SetDirty(true);
    }

    private void Fps_Changed(object sender, SelectionChangedEventArgs e)
    {
        if (!_loading)
        {
            SetDirty(true);
        }
    }

    private void DualLed_Changed(object sender, SelectionChangedEventArgs e)
    {
        if (!_loading)
        {
            SetDirty(true);
        }
    }

    private void Budget_Changed(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (_loading)
        {
            return;
        }
        UpdateReadouts();
        SetDirty(true);
    }

    private void Colour_Changed(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (_loading)
        {
            return;
        }
        UpdateReadouts();
        SetDirty(true);
    }

    private void Enable_Toggled(object sender, RoutedEventArgs e)
    {
        if (!_loading)
        {
            SetDirty(true);
        }
    }

    private async void Apply_Click(object sender, RoutedEventArgs e)
    {
        if (_document is null)
        {
            return;
        }

        SettingsDocument.SetString(_document, "source.kind", SelectedTag(SourceChoice) ?? "test-pattern");
        SettingsDocument.SetString(_document, "lighting.target_fps", SelectedTag(FpsChoice) ?? "fps30");
        SettingsDocument.SetString(_document, "lighting.dual_led", SelectedTag(DualLedChoice) ?? "same-color");
        SettingsDocument.SetNumber(_document, "lighting.color.brightness", BrightnessSlider.Value);
        SettingsDocument.SetNumber(_document, "lighting.color.saturation", SaturationSlider.Value);
        SettingsDocument.SetNumber(_document, "lighting.color.gamma", GammaSlider.Value);
        SettingsDocument.SetNumber(_document, "lighting.color.dark_boost", DarkBoostSlider.Value);
        SettingsDocument.SetNumber(_document, "lighting.color.smoothing", SmoothingSlider.Value);
        SettingsDocument.SetNumber(_document, "lighting.write_budget", (int)BudgetSlider.Value);
        SettingsDocument.SetBool(_document, "lighting.enabled", EnableSwitch.IsOn);

        string? error = await Service.ApplySettingsAsync(SettingsDocument.ToJson(_document));
        if (error is null)
        {
            SetDirty(false);
            Show("设置已应用。", InfoBarSeverity.Success);
        }
        else
        {
            Show(error, InfoBarSeverity.Error);
        }
    }

    private async void Reload_Click(object sender, RoutedEventArgs e) => await ReloadAsync();

    private static void SelectByTag(RadioButtons buttons, string? tag)
    {
        foreach (var item in buttons.Items)
        {
            if (item is RadioButton button && Equals(button.Tag, tag))
            {
                buttons.SelectedItem = button;
                return;
            }
        }
    }

    private static void SelectByTag(ComboBox combo, string? tag)
    {
        foreach (var item in combo.Items)
        {
            if (item is ComboBoxItem entry && Equals(entry.Tag, tag))
            {
                combo.SelectedItem = entry;
                return;
            }
        }
    }

    private static string? SelectedTag(RadioButtons buttons) =>
        (buttons.SelectedItem as RadioButton)?.Tag as string;

    private static string? SelectedTag(ComboBox combo) =>
        (combo.SelectedItem as ComboBoxItem)?.Tag as string;

    private static string? ReadString(JsonNode root, string path) =>
        Descend(root, path) is JsonValue value && value.TryGetValue<string>(out var text) ? text : null;

    private static bool ReadBool(JsonNode root, string path, bool fallback) =>
        Descend(root, path) is JsonValue value && value.TryGetValue<bool>(out var flag) ? flag : fallback;

    private static double ReadNumber(JsonNode root, string path, double fallback) =>
        Descend(root, path) is JsonValue value && value.TryGetValue<double>(out var number) ? number : fallback;

    private static JsonNode? Descend(JsonNode root, string path)
    {
        JsonNode? current = root;
        foreach (string segment in path.Split('.'))
        {
            if (current is not JsonObject obj || !obj.TryGetPropertyValue(segment, out JsonNode? next))
            {
                return null;
            }
            current = next;
        }
        return current;
    }

    private void Show(string message, InfoBarSeverity severity)
    {
        StatusBar.Message = message;
        StatusBar.Severity = severity;
        StatusBar.IsOpen = true;
    }
}
