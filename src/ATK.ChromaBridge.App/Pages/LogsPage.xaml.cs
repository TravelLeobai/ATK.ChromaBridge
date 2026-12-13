using ATK.ChromaBridge.Contracts;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using System.Text;

namespace ATK.ChromaBridge.App.Pages;

/// <summary>One row of the log view. A plain record so x:Bind can compile it.</summary>
public sealed class LogRow
{
    public required string Time { get; init; }
    public required string Level { get; init; }
    public required string Message { get; init; }
    public required Brush LevelBrush { get; init; }
}

public sealed partial class LogsPage : Page
{
    private BridgeService Service => App.Bridge;
    private DispatcherTimer? _timer;
    private string _minimumLevel = "TRACE";

    public LogsPage()
    {
        InitializeComponent();
        LevelChoice.SelectedIndex = 0;

        Loaded += async (_, _) =>
        {
            await Service.PullLogsAsync();
            Render();
            StartTimer();
        };
        Unloaded += (_, _) => _timer?.Stop();
    }

    private void StartTimer()
    {
        _timer ??= new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(800) };
        _timer.Tick -= OnTick;
        _timer.Tick += OnTick;
        _timer.Start();
    }

    private async void OnTick(object? sender, object e)
    {
        await Service.PullLogsAsync();
        Render();
    }

    private void Render()
    {
        var rows = new List<LogRow>();
        foreach (var entry in Service.RecentLogs)
        {
            if (!PassesFilter(entry.Level))
            {
                continue;
            }
            rows.Add(new LogRow
            {
                Time = entry.Timestamp,
                Level = entry.Level,
                Message = string.IsNullOrEmpty(entry.Target)
                    ? entry.Message
                    : $"{entry.Target}  {entry.Message}",
                LevelBrush = BrushFor(entry.Level),
            });
        }

        // Newest last, and only the tail: the list is a view onto the host's
        // ring, not a second archive.
        if (rows.Count > 800)
        {
            rows = rows.GetRange(rows.Count - 800, 800);
        }

        LogList.ItemsSource = rows;

        if (AutoScrollSwitch.IsOn && rows.Count > 0)
        {
            LogList.ScrollIntoView(rows[^1]);
        }

        FooterText.Text =
            $"{rows.Count} 行（主机环形缓冲保留最近约 2000 行；本机日志见 %LOCALAPPDATA%\\ATK.ChromaBridge\\logs\\host.log）";
    }

    private bool PassesFilter(string level) =>
        _minimumLevel switch
        {
            "ERROR" => level is "ERROR",
            "WARN" => level is "WARN" or "ERROR",
            "INFO" => level is "INFO" or "WARN" or "ERROR",
            _ => true,
        };

    private static Brush BrushFor(string level) =>
        level switch
        {
            "ERROR" => new SolidColorBrush(Colors.IndianRed),
            "WARN" => new SolidColorBrush(Colors.Goldenrod),
            "DEBUG" or "TRACE" => new SolidColorBrush(Colors.Gray),
            _ => new SolidColorBrush(Colors.SeaGreen),
        };

    private void Level_Changed(object sender, SelectionChangedEventArgs e)
    {
        if (LevelChoice.SelectedItem is ComboBoxItem { Tag: string tag })
        {
            _minimumLevel = tag;
            Render();
        }
    }

    private async void Refresh_Click(object sender, RoutedEventArgs e)
    {
        await Service.PullLogsAsync();
        Render();
    }

    private async void OpenFolder_Click(object sender, RoutedEventArgs e)
    {
        var path = await Service.Client.LogPathAsync();
        string? directory = path?.Directory;
        if (string.IsNullOrEmpty(directory))
        {
            directory = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "ATK.ChromaBridge",
                "logs");
        }

        try
        {
            Directory.CreateDirectory(directory);
            await Windows.System.Launcher.LaunchFolderPathAsync(directory);
        }
        catch (Exception error)
        {
            FooterText.Text = $"无法打开日志目录：{error.Message}";
        }
    }

    private async void Export_Click(object sender, RoutedEventArgs e)
    {
        var builder = new StringBuilder();
        foreach (var entry in Service.RecentLogs)
        {
            builder.AppendLine($"{entry.Timestamp}  {entry.Level,-5} {entry.Target}  {entry.Message}");
        }

        try
        {
            string directory = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "ATK.ChromaBridge",
                "exports");
            Directory.CreateDirectory(directory);
            string path = Path.Combine(directory, $"log-{DateTime.Now:yyyyMMdd-HHmmss}.log");
            await File.WriteAllTextAsync(path, builder.ToString(), Encoding.UTF8);
            FooterText.Text = $"已导出 {path}";
        }
        catch (Exception error)
        {
            FooterText.Text = $"导出失败：{error.Message}";
        }
    }
}
