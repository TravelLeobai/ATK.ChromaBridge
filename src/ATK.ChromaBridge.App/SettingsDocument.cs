using System.Text.Json;
using System.Text.Json.Nodes;

namespace ATK.ChromaBridge.App;

/// <summary>
/// Edits the host's settings document without owning it.
/// </summary>
/// <remarks>
/// The host owns the settings file; this class reads the document, changes one
/// path, and posts the whole thing back. That keeps one writer for the file and
/// means a UI change cannot silently diverge from what the bridge is running.
///
/// Paths use the host's field names, which are snake_case because the Rust
/// structs carry no rename attribute. A wrong path would be a silent no-op, so
/// <see cref="Set"/> reports whether it found the path.
/// </remarks>
public static class SettingsDocument
{
    public static JsonNode Parse(string json) =>
        JsonNode.Parse(json)
        ?? throw new InvalidOperationException("the host returned an empty settings document");

    public static bool Set(JsonNode root, string path, JsonNode? value)
    {
        string[] segments = path.Split('.');
        JsonNode? current = root;

        for (int index = 0; index < segments.Length; index++)
        {
            if (current is not JsonObject obj)
            {
                return false;
            }

            bool last = index == segments.Length - 1;
            if (last)
            {
                obj[segments[index]] = value;
                return true;
            }

            if (obj[segments[index]] is not JsonNode child)
            {
                return false;
            }
            current = child;
        }

        return false;
    }

    public static bool SetBool(JsonNode root, string path, bool value) =>
        Set(root, path, JsonValue.Create(value));

    public static bool SetNumber(JsonNode root, string path, double value) =>
        Set(root, path, JsonValue.Create(value));

    public static bool SetString(JsonNode root, string path, string value) =>
        Set(root, path, JsonValue.Create(value));

    public static string ToJson(JsonNode root) =>
        root.ToJsonString(new JsonSerializerOptions { WriteIndented = true });
}
