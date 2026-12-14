using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;
using Autodesk.Revit.DB;

namespace Bimpipe.RevitDaemon
{
    internal sealed class GuardViolationException : BimpipeException
    {
        public GuardViolationException(string errorCode, string message, string hint = null, Dictionary<string, object> context = null)
            : base(errorCode, message, hint: hint, retryable: false, context: context)
        {
        }
    }

    /// <summary>
    /// Enforces document targeting (--doc / expected_doc) and persistent read-only protection
    /// rules (%LOCALAPPDATA%\bimpipe\guards.json) so agents can never accidentally mutate
    /// production Revit models when multiple Revit sessions are open.
    /// </summary>
    internal static class GuardPolicy
    {
        private static readonly object FileLock = new object();

        public static string GuardsFilePath
        {
            get
            {
                var root = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
                return Path.Combine(root, "bimpipe", "guards.json");
            }
        }

        public static Dictionary<string, object> LoadConfig()
        {
            lock (FileLock)
            {
                try
                {
                    var path = GuardsFilePath;
                    if (!File.Exists(path))
                        return EmptyConfig();

                    var raw = File.ReadAllText(path, Encoding.UTF8);
                    var parsed = JsonCodec.DeserializeObject(raw);
                    return NormalizeConfig(parsed);
                }
                catch
                {
                    return EmptyConfig();
                }
            }
        }

        public static void SaveConfig(Dictionary<string, object> cfg)
        {
            lock (FileLock)
            {
                var path = GuardsFilePath;
                var dir = Path.GetDirectoryName(path);
                if (!string.IsNullOrEmpty(dir))
                    Directory.CreateDirectory(dir);

                var normalized = NormalizeConfig(cfg);
                var tmp = path + ".tmp";
                File.WriteAllText(tmp, JsonCodec.Serialize(normalized), new UTF8Encoding(false));
                if (File.Exists(path))
                    File.Delete(path);
                File.Move(tmp, path);
            }
        }

        public static void AssertExpectedDocument(Document doc, string expectedDoc)
        {
            if (string.IsNullOrWhiteSpace(expectedDoc))
                return;

            if (doc == null)
                throw new GuardViolationException(
                    "DOC_MISMATCH",
                    $"Expected active document matching '{expectedDoc}', but no Revit document is open.",
                    hint: "Open the target .rvt project first via 'bimpipe doc open <path>' or select another --target.",
                    context: new Dictionary<string, object>(StringComparer.Ordinal) { ["expected_doc"] = expectedDoc });

            string title = doc.Title ?? string.Empty;
            string path = doc.PathName ?? string.Empty;
            string stem = string.IsNullOrEmpty(path) ? string.Empty : Path.GetFileNameWithoutExtension(path);

            if (!MatchesPattern(title, expectedDoc) &&
                !MatchesPattern(stem, expectedDoc) &&
                !MatchesPattern(path, expectedDoc))
            {
                throw new GuardViolationException(
                    "DOC_MISMATCH",
                    $"Active Revit document '{title}' (path='{path}') does not match required --doc '{expectedDoc}'. Operation aborted before touching the model.",
                    hint: $"Switch active tab in Revit or pass --doc \"{title}\" (or check 'bimpipe targets' for another Revit instance).",
                    context: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["expected_doc"] = expectedDoc,
                        ["active_document"] = title,
                        ["active_path"] = path
                    });
            }
        }

        public static void AssertWritable(Document doc, int pid, string revitVersion)
        {
            if (doc != null && doc.IsReadOnly)
            {
                throw new GuardViolationException(
                    "READ_ONLY_GUARD",
                    $"Active document '{doc.Title}' is open Read-Only in Revit.",
                    hint: "Only read-only commands (info, pull, plan, export, capture --view active) are allowed on Read-Only models.",
                    context: new Dictionary<string, object>(StringComparer.Ordinal) { ["active_document"] = doc.Title ?? string.Empty });
            }

            var cfg = LoadConfig();

            var lockedPids = GetStringList(cfg, "read_only_pids");
            if (lockedPids.Any(p => string.Equals(p, pid.ToString(), StringComparison.OrdinalIgnoreCase)))
            {
                throw new GuardViolationException(
                    "READ_ONLY_GUARD",
                    $"Revit instance PID {pid} is locked read-only by {GuardsFilePath}.",
                    hint: $"Run 'bimpipe guard unlock --pid {pid}' to allow writes, or use read-only commands (pull/plan/export).",
                    context: new Dictionary<string, object>(StringComparer.Ordinal) { ["pid"] = pid });
            }

            var lockedVers = GetStringList(cfg, "read_only_versions");
            if (!string.IsNullOrEmpty(revitVersion) &&
                lockedVers.Any(v => string.Equals(v, revitVersion, StringComparison.OrdinalIgnoreCase)))
            {
                throw new GuardViolationException(
                    "READ_ONLY_GUARD",
                    $"Revit {revitVersion} is locked read-only by {GuardsFilePath}.",
                    hint: $"Run 'bimpipe guard unlock --revit {revitVersion}' to allow writes.",
                    context: new Dictionary<string, object>(StringComparer.Ordinal) { ["revit_version"] = revitVersion });
            }

            if (doc != null)
            {
                string title = doc.Title ?? string.Empty;
                string path = doc.PathName ?? string.Empty;
                foreach (var pat in GetStringList(cfg, "read_only_docs"))
                {
                    if (MatchesPattern(title, pat) || MatchesPattern(path, pat))
                    {
                        throw new GuardViolationException(
                            "READ_ONLY_GUARD",
                            $"Document '{title}' matches read-only guard rule '{pat}' in {GuardsFilePath}. Mutating RPC aborted.",
                            hint: $"Run 'bimpipe guard unlock --doc-pattern \"{pat}\"' to allow writes, or use read-only commands (pull/plan/export).",
                            context: new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["active_document"] = title,
                                ["matched_rule"] = pat
                            });
                    }
                }
            }
        }

        public static bool IsProtected(Document doc, int pid, string revitVersion, out string reason)
        {
            try
            {
                AssertWritable(doc, pid, revitVersion);
                reason = null;
                return false;
            }
            catch (GuardViolationException ex)
            {
                reason = ex.Message;
                return true;
            }
        }

        public static bool MatchesPattern(string value, string pattern)
        {
            if (string.IsNullOrWhiteSpace(value) || string.IsNullOrWhiteSpace(pattern))
                return false;

            string p = pattern.Trim();
            if (p.IndexOf('*') >= 0 || p.IndexOf('?') >= 0)
            {
                string rx = "^" + Regex.Escape(p).Replace("\\*", ".*").Replace("\\?", ".") + "$";
                return Regex.IsMatch(value, rx, RegexOptions.IgnoreCase);
            }

            return value.IndexOf(p, StringComparison.OrdinalIgnoreCase) >= 0;
        }

        private static Dictionary<string, object> EmptyConfig()
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["read_only_docs"] = new List<object>(),
                ["read_only_pids"] = new List<object>(),
                ["read_only_versions"] = new List<object>()
            };
        }

        private static Dictionary<string, object> NormalizeConfig(Dictionary<string, object> raw)
        {
            var res = EmptyConfig();
            if (raw == null) return res;
            foreach (var key in new[] { "read_only_docs", "read_only_pids", "read_only_versions" })
            {
                var items = GetStringList(raw, key)
                    .Distinct(StringComparer.OrdinalIgnoreCase)
                    .Cast<object>()
                    .ToList();
                res[key] = items;
            }
            return res;
        }

        private static List<string> GetStringList(Dictionary<string, object> dict, string key)
        {
            var list = new List<string>();
            if (dict == null || !dict.TryGetValue(key, out var val) || !(val is IList<object> raw))
                return list;
            foreach (var item in raw)
            {
                var s = Convert.ToString(item);
                if (!string.IsNullOrWhiteSpace(s))
                    list.Add(s.Trim());
            }
            return list;
        }
    }
}
