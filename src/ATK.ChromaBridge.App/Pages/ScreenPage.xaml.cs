using ATK.ChromaBridge.App;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using System.Globalization;
using System.Text.Json.Nodes;

namespace ATK.ChromaBridge.App.Pages;

public sealed partial class ScreenPage : Page
{
    private BridgeService Service => App.Bridge;
    private JsonNode? _document;

    public ScreenPage()
    {
        InitializeComponent();
        Loaded += async (_, _) =>
        {
            await ReloadAsync();
            BackendNote.Text =
                "GPU 路径需要 Windows Graphics Capture 与 D3D11。若初始化失败，采样器会退化为模拟实现，" +
                "并在概览页显示为 simulated —— 不会伪装成真实屏幕采集。";
        };
    }

    private async Task ReloadAsync()
    {
        string? json = await Service.SettingsJsonAsync();
        if (string.IsNullOrEmpty(json))
        {
            return;
        }

        _document = SettingsDocument.Parse(json);
        XSlider.Value = ReadNumber("source.region.x", 0.0);
        YSlider.Value = ReadNumber("source.region.y", 0.0);
        WSlider.Value = ReadNumber("source.region.w", 1.0);
        HSlider.Value = ReadNumber("source.region.h", 1.0);
        MarginSlider.Value = ReadNumber("source.mapping.margin", 0.02);
        UpdateReadouts();
    }

    private void UpdateReadouts()
    {
        XText.Text = XSlider.Value.ToString("0.00", CultureInfo.CurrentCulture);
        YText.Text = YSlider.Value.ToString("0.00", CultureInfo.CurrentCulture);
        WText.Text = WSlider.Value.ToString("0.00", CultureInfo.CurrentCulture);
        HText.Text = HSlider.Value.ToString("0.00", CultureInfo.CurrentCulture);
        MarginText.Text = MarginSlider.Value.ToString("0.00", CultureInfo.CurrentCulture);
    }

    private void Region_Changed(object sender, RangeBaseValueChangedEventArgs e) => UpdateReadouts();

    private async void Apply_Click(object sender, RoutedEventArgs e)
    {
        if (_document is null)
        {
            await ReloadAsync();
            if (_document is null)
            {
                Show("无法读取设置。", InfoBarSeverity.Error);
                return;
            }
        }

        SettingsDocument.SetNumber(_document, "source.region.x", XSlider.Value);
        SettingsDocument.SetNumber(_document, "source.region.y", YSlider.Value);
        SettingsDocument.SetNumber(_document, "source.region.w", WSlider.Value);
        SettingsDocument.SetNumber(_document, "source.region.h", HSlider.Value);

        // The mapping is a tagged enum; write it whole rather than poking at
        // individual fields that may not exist yet.
        _document["source"]!["mapping"] = new JsonObject
        {
            ["kind"] = "grid",
            ["region"] = new JsonObject
            {
                ["x"] = XSlider.Value,
                ["y"] = YSlider.Value,
                ["w"] = WSlider.Value,
                ["h"] = HSlider.Value,
            },
            ["margin"] = MarginSlider.Value,
        };

        string? error = await Service.ApplySettingsAsync(SettingsDocument.ToJson(_document));
        Show(error ?? "采样区域已应用。", error is null ? InfoBarSeverity.Success : InfoBarSeverity.Error);
    }

    private async void Reset_Click(object sender, RoutedEventArgs e)
    {
        XSlider.Value = 0;
        YSlider.Value = 0;
        WSlider.Value = 1;
        HSlider.Value = 1;
        MarginSlider.Value = 0.02;
        await ReloadAsync();
    }

    private double ReadNumber(string path, double fallback)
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
        return current is JsonValue value && value.TryGetValue<double>(out double number) ? number : fallback;
    }

    private void Show(string message, InfoBarSeverity severity)
    {
        StatusBar.Message = message;
        StatusBar.Severity = severity;
        StatusBar.IsOpen = true;
    }
}
