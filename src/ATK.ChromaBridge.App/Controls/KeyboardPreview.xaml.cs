using ATK.ChromaBridge.Contracts;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.UI;

namespace ATK.ChromaBridge.App.Controls;

/// <summary>
/// Draws the board from a <see cref="Preview"/> frame.
/// </summary>
/// <remarks>
/// The layout is rebuilt only when the key set changes; per frame it only
/// assigns <c>Fill</c> on existing rectangles. Rebuilding 126 shapes at 30 Hz
/// would spend more time in layout than the bridge spends on HID.
///
/// Two rectangles per key, not one with a gradient: the dual-LED boards address
/// upper and lower independently, and a solid split is what the hardware
/// actually looks like.
/// </remarks>
public sealed partial class KeyboardPreview : UserControl
{
    private const double Unit = 54.0;
    private const double Gap = 3.0;

    private readonly List<(Rectangle Upper, Rectangle Lower, PreviewKey Key)> _cells = new();
    private string _layoutSignature = string.Empty;
    private ulong _lastSeq;

    public KeyboardPreview()
    {
        InitializeComponent();
        Unloaded += (_, _) => _cells.Clear();
    }

    public void Render(Preview preview)
    {
        if (preview.Keys.Count == 0 || preview.Seq == _lastSeq)
        {
            return;
        }
        _lastSeq = preview.Seq;

        string signature = $"{preview.Keys.Count}:{preview.Planes}:{preview.WidthU}";
        if (!string.Equals(signature, _layoutSignature, StringComparison.Ordinal))
        {
            BuildLayout(preview);
            _layoutSignature = signature;
        }

        for (int index = 0; index < _cells.Count; index++)
        {
            var (upper, lower, key) = _cells[index];
            uint upperColor = key.LedUpper is { } upperLed ? preview.Color(0, upperLed) : 0u;
            uint lowerColor = key.LedLower is { } lowerLed && preview.Planes > 1
                ? preview.Color(1, lowerLed)
                : upperColor;

            upper.Fill = ToBrush(upperColor);
            lower.Fill = ToBrush(lowerColor);
        }

        SequenceText.Text = $"frame {preview.Seq} · {preview.Planes} plane(s) · {preview.LedCount} LEDs" +
                            (preview.Simulated ? " · simulated device" : string.Empty);
    }

    private void BuildLayout(Preview preview)
    {
        Board.Children.Clear();
        _cells.Clear();

        double width = Math.Max(1.0, preview.WidthU) * Unit;
        double height = 5.0 * Unit;
        Board.Width = width;
        Board.Height = height;

        foreach (var key in preview.Keys)
        {
            double x = key.X * Unit + Gap / 2;
            double y = key.Y * Unit + Gap / 2;
            double w = key.W * Unit - Gap;
            double h = key.H * Unit - Gap;

            var separator = new Rectangle
            {
                Width = w,
                Height = h,
                RadiusX = 6,
                RadiusY = 6,
                Stroke = new SolidColorBrush(Color.FromArgb(60, 0, 0, 0)),
                StrokeThickness = 1,
            };
            Canvas.SetLeft(separator, x);
            Canvas.SetTop(separator, y);
            Board.Children.Add(separator);

            var upper = new Rectangle
            {
                Width = w,
                Height = h / 2 - 1,
                RadiusX = 6,
                RadiusY = 6,
                Fill = new SolidColorBrush(Colors.Black),
            };
            Canvas.SetLeft(upper, x);
            Canvas.SetTop(upper, y);
            Board.Children.Add(upper);

            var lower = new Rectangle
            {
                Width = w,
                Height = h / 2 - 1,
                RadiusX = 6,
                RadiusY = 6,
                Fill = new SolidColorBrush(Colors.Black),
            };
            Canvas.SetLeft(lower, x);
            Canvas.SetTop(lower, y + h / 2 + 1);
            Board.Children.Add(lower);

            if (!string.IsNullOrEmpty(key.Label))
            {
                var label = new TextBlock
                {
                    Text = key.Label,
                    FontSize = 13,
                    Foreground = new SolidColorBrush(Color.FromArgb(220, 255, 255, 255)),
                    IsHitTestVisible = false,
                };
                Canvas.SetLeft(label, x + 4);
                Canvas.SetTop(label, y + h / 2 - 11);
                Board.Children.Add(label);
            }

            _cells.Add((upper, lower, key));
        }
    }

    private static SolidColorBrush ToBrush(uint rgb)
    {
        byte r = (byte)((rgb >> 16) & 0xff);
        byte g = (byte)((rgb >> 8) & 0xff);
        byte b = (byte)(rgb & 0xff);

        // A black LED must still be visible as an unlit cell, otherwise the
        // keyboard looks like it has holes in it.
        if (r == 0 && g == 0 && b == 0)
        {
            return new SolidColorBrush(Color.FromArgb(255, 22, 22, 24));
        }
        return new SolidColorBrush(Color.FromArgb(255, r, g, b));
    }
}
