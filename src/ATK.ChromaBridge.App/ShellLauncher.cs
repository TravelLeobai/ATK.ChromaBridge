using Windows.System;

namespace ATK.ChromaBridge.App;

/// <summary>
/// The two things the Chroma page can start that are not ours: the Windows
/// Dynamic Lighting settings and Razer's own app.
/// </summary>
/// <remarks>
/// Both return a message when they fail, and the message is what the page
/// shows. Opening a settings URI can fail on builds that do not have the page,
/// and Razer's app can be installed somewhere this code did not look; saying so
/// is better than a button that appears to work.
/// </remarks>
public static class ShellLauncher
{
    /// <summary>The Settings page for Dynamic Lighting, on the builds that have it.</summary>
    /// <remarks>
    /// A page this Windows build does not recognise is ignored silently: Settings
    /// opens (or comes to the front) on its home page and nothing reports an
    /// error. That is documented behaviour of the <c>ms-settings:</c> scheme and
    /// the reason the page's success message names the manual path as well.
    /// </remarks>
    private const string DynamicLightingUri = "ms-settings:dynamiclighting";

    public static async Task<string?> OpenDynamicLightingAsync()
    {
        try
        {
            if (await Launcher.LaunchUriAsync(new Uri(DynamicLightingUri)))
            {
                return null;
            }
        }
        catch (Exception error)
        {
            AppLog.Write("LaunchUriAsync for Dynamic Lighting failed", error);
        }

        // The WinRT launcher refuses some unpackaged contexts; the shell itself
        // does not. Same URI, one level lower.
        try
        {
            using var process = System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo
            {
                FileName = DynamicLightingUri,
                UseShellExecute = true,
            });

            if (process is not null)
            {
                return null;
            }
        }
        catch (Exception error)
        {
            AppLog.Write("shell launch of the Dynamic Lighting settings failed", error);
            return $"打不开「动态照明」设置页：{error.Message}。手动路径：设置 → 个性化 → 动态照明。";
        }

        return "系统没有响应「动态照明」设置页。手动路径：设置 → 个性化 → 动态照明。";
    }

    /// <summary>
    /// Start Razer's app from wherever it was installed.
    /// </summary>
    /// <remarks>
    /// There is no documented URI scheme for Synapse, so this looks for the
    /// executable in the two Program Files trees and then for a Start-menu
    /// shortcut. If none of those exist it says so rather than launching
    /// something adjacent and calling it success.
    /// </remarks>
    public static string? OpenChromaApp()
    {
        foreach (string candidate in FindRazerExecutables())
        {
            try
            {
                using var process = System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo
                {
                    FileName = candidate,
                    UseShellExecute = true,
                });

                if (process is not null)
                {
                    return null;
                }
            }
            catch (Exception error)
            {
                AppLog.Write($"could not start {candidate}", error);
            }
        }

        foreach (string shortcut in FindRazerShortcuts())
        {
            try
            {
                using var process = System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo
                {
                    FileName = shortcut,
                    UseShellExecute = true,
                });

                if (process is not null)
                {
                    return null;
                }
            }
            catch (Exception error)
            {
                AppLog.Write($"could not start the shortcut {shortcut}", error);
            }
        }

        return "没有找到 Razer Synapse / Chroma 应用（已查 Program Files 与开始菜单）。若已安装，请手动启动它。";
    }

    private static IEnumerable<string> FindRazerExecutables()
    {
        string[] names =
        {
            "RazerAppEngine.exe",
            "Razer Synapse 4.exe",
            "Razer Synapse 3.exe",
            "RazerSynapse.exe",
        };

        foreach (var root in ProgramFilesRoots())
        {
            string directory = Path.Combine(root, "Razer");
            if (!Directory.Exists(directory))
            {
                continue;
            }

            string[] files;
            try
            {
                files = Directory.GetFiles(directory, "*.exe", SearchOption.AllDirectories);
            }
            catch (Exception error)
            {
                AppLog.Write($"could not enumerate {directory}", error);
                continue;
            }

            // The launcher names are matched exactly; a random helper exe in the
            // same tree is not the app the user asked for.
            foreach (string name in names)
            {
                foreach (string file in files)
                {
                    if (string.Equals(Path.GetFileName(file), name, StringComparison.OrdinalIgnoreCase))
                    {
                        yield return file;
                    }
                }
            }
        }
    }

    private static IEnumerable<string> FindRazerShortcuts()
    {
        var roots = new List<string>
        {
            Environment.GetFolderPath(Environment.SpecialFolder.StartMenu),
            Environment.GetFolderPath(Environment.SpecialFolder.CommonStartMenu),
        };

        foreach (string root in roots)
        {
            if (!Directory.Exists(root))
            {
                continue;
            }

            string[] shortcuts;
            try
            {
                shortcuts = Directory.GetFiles(root, "*.lnk", SearchOption.AllDirectories);
            }
            catch (Exception error)
            {
                AppLog.Write($"could not enumerate {root}", error);
                continue;
            }

            foreach (string shortcut in shortcuts)
            {
                string name = Path.GetFileNameWithoutExtension(shortcut);
                if (name.Contains("razer", StringComparison.OrdinalIgnoreCase))
                {
                    yield return shortcut;
                }
            }
        }
    }

    private static IEnumerable<string> ProgramFilesRoots()
    {
        string programFiles = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
        string programFilesX86 = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86);

        if (!string.IsNullOrWhiteSpace(programFiles))
        {
            yield return programFiles;
        }

        if (!string.IsNullOrWhiteSpace(programFilesX86))
        {
            yield return programFilesX86;
        }
    }
}
