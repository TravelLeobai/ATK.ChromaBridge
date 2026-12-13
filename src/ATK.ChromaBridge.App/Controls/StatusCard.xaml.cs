using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace ATK.ChromaBridge.App.Controls;

/// <summary>
/// One status tile: a title, a value, a line of evidence, and a tone.
/// </summary>
/// <remarks>
/// The tone is a string rather than an enum so a page can bind it straight from
/// the service without a converter. Unrecognised tones fall back to the neutral
/// glyph — a wrong colour is worse than no colour on a page whose whole job is
/// to be trustworthy about what is known.
/// </remarks>
public sealed partial class StatusCard : UserControl
{
    public static readonly DependencyProperty TitleProperty = DependencyProperty.Register(
        nameof(Title),
        typeof(string),
        typeof(StatusCard),
        new PropertyMetadata(string.Empty));

    public static readonly DependencyProperty ValueProperty = DependencyProperty.Register(
        nameof(Value),
        typeof(string),
        typeof(StatusCard),
        new PropertyMetadata("—"));

    public static readonly DependencyProperty DetailProperty = DependencyProperty.Register(
        nameof(Detail),
        typeof(string),
        typeof(StatusCard),
        new PropertyMetadata(string.Empty));

    public static readonly DependencyProperty ToneProperty = DependencyProperty.Register(
        nameof(Tone),
        typeof(string),
        typeof(StatusCard),
        new PropertyMetadata("unknown", OnToneChanged));

    public StatusCard()
    {
        InitializeComponent();
        ApplyTone(Tone);
    }

    public string Title
    {
        get => (string)GetValue(TitleProperty);
        set => SetValue(TitleProperty, value);
    }

    public string Value
    {
        get => (string)GetValue(ValueProperty);
        set => SetValue(ValueProperty, value);
    }

    public string Detail
    {
        get => (string)GetValue(DetailProperty);
        set => SetValue(DetailProperty, value);
    }

    /// <summary>One of "ok", "warn", "bad", "info", "unknown".</summary>
    public string Tone
    {
        get => (string)GetValue(ToneProperty);
        set => SetValue(ToneProperty, value);
    }

    private static void OnToneChanged(DependencyObject sender, DependencyPropertyChangedEventArgs args)
    {
        if (sender is StatusCard card)
        {
            card.ApplyTone(args.NewValue as string);
        }
    }

    private void ApplyTone(string? tone)
    {
        // Segoe Fluent Icons glyphs. A box for an unknown glyph only happens if
        // these are edited to something that is not a codepoint, so they are
        // spelled out rather than named.
        (string glyph, string brushKey) = tone switch
        {
            BridgeService.ToneOk => ("\uE73E", "SystemFillColorSuccessBrush"),
            BridgeService.ToneWarn => ("\uE7BA", "SystemFillColorCautionBrush"),
            BridgeService.ToneBad => ("\uEA39", "SystemFillColorCriticalBrush"),
            BridgeService.ToneInfo => ("\uE946", "TextFillColorSecondaryBrush"),
            _ => ("\uE9CE", "TextFillColorTertiaryBrush"),
        };

        ToneIcon.Glyph = glyph;

        // A missing theme brush must not throw on a status update, so the icon
        // simply keeps its inherited foreground if the lookup fails.
        if (TryFindBrush(brushKey) is { } brush)
        {
            ToneIcon.Foreground = brush;
        }
    }

    private static Brush? TryFindBrush(string key)
    {
        try
        {
            if (Application.Current.Resources.TryGetValue(key, out object value) && value is Brush brush)
            {
                return brush;
            }
        }
        catch (Exception error)
        {
            AppLog.Write($"theme brush {key} could not be resolved", error);
        }

        return null;
    }
}
