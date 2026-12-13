using System.Globalization;

namespace ATK.ChromaBridge.App;

/// <summary>
/// Minimal append-only log for the app process.
/// </summary>
/// <remarks>
/// The app is unpackaged and has no console, so an exception during startup
/// would otherwise disappear. This writes to
/// <c>%LOCALAPPDATA%\ATK.ChromaBridge\app.log</c>, capped so a runaway error
/// loop cannot fill the disk.
/// </remarks>
public static class AppLog
{
    private static readonly object Gate = new();
    private static string? _path;

    public static string Path
    {
        get
        {
            if (_path is null)
            {
                string directory = System.IO.Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                    "ATK.ChromaBridge");
                try
                {
                    Directory.CreateDirectory(directory);
                }
                catch (Exception)
                {
                    // Nothing useful to do; the log is best-effort by design.
                }
                _path = System.IO.Path.Combine(directory, "app.log");
            }
            return _path;
        }
    }

    public static void Write(string message)
    {
        try
        {
            lock (Gate)
            {
                var info = new FileInfo(Path);
                if (info.Exists && info.Length > 2 * 1024 * 1024)
                {
                    string rotated = Path + ".1";
                    File.Delete(rotated);
                    File.Move(Path, rotated);
                }

                string stamp = DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss.fff", CultureInfo.InvariantCulture);
                File.AppendAllText(Path, $"{stamp}  {message}{Environment.NewLine}");
            }
        }
        catch (Exception)
        {
            // Logging must never take the app down.
        }
    }

    public static void Write(string message, Exception error) =>
        Write($"{message}: {error.GetType().Name}: {error.Message}\n{error.StackTrace}");
}
