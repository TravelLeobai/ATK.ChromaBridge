using ATK.ChromaBridge.Contracts;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace ATK.ChromaBridge.App.Pages;

public sealed partial class OverviewPage : Page
{
    private BridgeService Service => App.Bridge;

    public OverviewPage()
    {
        InitializeComponent();
        Loaded += OnLoaded;
        Unloaded += OnUnloaded;
    }

    private void OnLoaded(object sender, RoutedEventArgs e)
    {
        Service.PreviewChanged += OnPreview;
        // Only this page draws frames; everything else would be polling the pipe
        // for a picture nobody is looking at.
        Service.PreviewWanted = true;
        _ = Service.RefreshStatusAsync();
    }

    private void OnUnloaded(object sender, RoutedEventArgs e)
    {
        Service.PreviewChanged -= OnPreview;
        Service.PreviewWanted = false;
    }

    private void OnPreview(object? sender, Preview preview)
    {
        Preview.Render(preview);
    }

    private async void Pause_Click(object sender, RoutedEventArgs e)
    {
        await Service.TogglePauseAsync();
        PauseButton.Content = Service.Paused ? "Resume lighting" : "Pause lighting";
    }

    private async void Release_Click(object sender, RoutedEventArgs e)
    {
        await Service.ReleaseAsync();
        await Service.RefreshStatusAsync();
        ShowError(Service.LastError);
    }

    private void ShowError(string message)
    {
        if (string.IsNullOrWhiteSpace(message))
        {
            ErrorBar.IsOpen = false;
            return;
        }
        ErrorBar.Message = message;
        ErrorBar.IsOpen = true;
    }
}
