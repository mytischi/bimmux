using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Security;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    internal sealed class GuardViolationException : BimmuxException
    {
        public GuardViolationException(string errorCode, string message, string hint = null, Dictionary<string, object> context = null)
            : base(errorCode, message, hint: hint, retryable: false, context: context)
        {
        }
    }

    /// <summary>
    /// Enforces document targeting (--doc / expected_doc) and persistent read-only protection
    /// rules (%LOCALAPPDATA%\bimmux\guards.json) so agents can never accidentally mutate
    /// production Revit models when multiple Revit sessions are open.
    /// Loading is fail-closed: only a missing guards.json resolves to an empty rule set.
    /// </summary>
    internal static class GuardPolicy
    {
        private static readonly object FileLock = new object();
        private static readonly string[] GuardKeys = { "read_only_docs", "read_only_pids", "read_only_versions" };
        private const string CorruptHint =
            "Inspect and fix guards.json, remove it, or run 'bimmux guard unlock --all' to reset.";
        private const string UnreadableHint =
            "Check read permissions on guards.json, inspect/fix it, or remove it explicitly.";

        public static string GuardsFilePath
        {
            get
            {
                var root = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
                return Path.Combine(root, "bimmux", "guards.json");
            }
        }

        public static Dictionary<string, object> LoadConfig()
        {
            return LoadConfigFrom(GuardsFilePath);
        }

        /// <summary>
        /// Pure-managed fail-closed loader for a guards.json file at <paramref name="path"/>.
        /// Returns an empty rule set only when the file does not exist; throws
        /// <see cref="GuardViolationException"/> on unreadable, empty, corrupt, non-object,
        /// or wrongly-typed files.
        /// </summary>
        internal static Dictionary<string, object> LoadConfigFrom(string path)
        {
            lock (FileLock)
            {
                if (string.IsNullOrWhiteSpace(path))
                    throw CorruptGuardsException(path ?? "guards.json", "guards file path is empty");

                // File.Exists returns false for directories in .NET, so check Directory.Exists first.
                if (Directory.Exists(path))
                    throw UnreadableGuardsException(path, "path is a directory");

                if (!File.Exists(path))
                    return EmptyConfig();

                string raw;
                try
                {
                    raw = RetryTransientIo(() => File.ReadAllText(path, Encoding.UTF8));
                }
                catch (FileNotFoundException)
                {
                    return EmptyConfig();
                }
                catch (DirectoryNotFoundException)
                {
                    return EmptyConfig();
                }
                catch (Exception ex) when (ex is IOException || ex is UnauthorizedAccessException || ex is SecurityException)
                {
                    throw UnreadableGuardsException(path, ex.Message);
                }

                if (raw.Length > 0 && raw[0] == '\uFEFF')
                    raw = raw.Substring(1);

                if (string.IsNullOrWhiteSpace(raw))
                    throw CorruptGuardsException(path, "file is empty");

                Dictionary<string, object> parsed;
                try
                {
                    parsed = JsonCodec.DeserializeObject(raw);
                }
                catch (Exception ex)
                {
                    throw CorruptGuardsException(path, $"invalid JSON ({ex.Message})");
                }

                if (parsed == null)
                    throw CorruptGuardsException(path, "expected a JSON object");

                return ValidateAndNormalizeConfig(parsed, path);
            }
        }

        public static void SaveConfig(Dictionary<string, object> cfg)
        {
            SaveConfigTo(GuardsFilePath, cfg);
        }

        internal static void SaveConfigTo(string path, Dictionary<string, object> cfg)
        {
            lock (FileLock)
            {
                if (string.IsNullOrWhiteSpace(path))
                    throw new ArgumentException("Guards file path cannot be empty.", nameof(path));
                if (Directory.Exists(path))
                    throw new IOException($"Cannot write guards file '{path}': path is a directory.");

                var dir = Path.GetDirectoryName(path);
                if (!string.IsNullOrEmpty(dir))
                    Directory.CreateDirectory(dir);

                var normalized = ValidateAndNormalizeConfig(cfg ?? EmptyConfig(), path);
                var payload = JsonCodec.Serialize(normalized) + "\n";
                var bytes = new UTF8Encoding(false).GetBytes(payload);

                var fileName = Path.GetFileName(path);
                if (string.IsNullOrEmpty(fileName))
                    fileName = "guards.json";
                var tmpName = $".{fileName}.{Process.GetCurrentProcess().Id}.{Guid.NewGuid():N}.tmp";
                var tmp = string.IsNullOrEmpty(dir) ? tmpName : Path.Combine(dir, tmpName);

                try
                {
                    using (var fs = new FileStream(tmp, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                    {
                        fs.Write(bytes, 0, bytes.Length);
                        fs.Flush(true);
                    }

                    RetryTransientIo(() =>
                    {
#if NET8_0_OR_GREATER
                        File.Move(tmp, path, overwrite: true);
#else
                        if (File.Exists(path))
                            File.Replace(tmp, path, destinationBackupFileName: null, ignoreMetadataErrors: true);
                        else
                            File.Move(tmp, path);
#endif
                        return true;
                    });
                }
                catch
                {
                    try
                    {
                        if (File.Exists(tmp))
                            File.Delete(tmp);
                    }
                    catch
                    {
                        // Best-effort temp file cleanup.
                    }
                    throw;
                }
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
                    hint: "Open the target .rvt project first via 'bimmux doc open <path>' or select another --target.",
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
                    hint: $"Switch active tab in Revit or pass --doc \"{title}\" (or check 'bimmux targets' for another Revit instance).",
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
            AssertWritableAt(
                GuardsFilePath,
                doc?.Title,
                doc?.PathName,
                doc != null && doc.IsReadOnly,
                pid,
                revitVersion);
        }

        /// <summary>
        /// Pure-managed write-guard enforcement for headless unit tests and Revit daemon calls.
        /// Fails closed if <paramref name="guardsPath"/> is corrupt or unreadable.
        /// </summary>
        internal static void AssertWritableAt(
            string guardsPath,
            string docTitle,
            string docPath,
            bool docIsReadOnly,
            int pid,
            string revitVersion)
        {
            if (docIsReadOnly)
            {
                throw new GuardViolationException(
                    "READ_ONLY_GUARD",
                    $"Active document '{docTitle ?? string.Empty}' is open Read-Only in Revit.",
                    hint: "Only read-only commands (info, pull, plan, export, capture --view active) are allowed on Read-Only models.",
                    context: new Dictionary<string, object>(StringComparer.Ordinal) { ["active_document"] = docTitle ?? string.Empty });
            }

            var cfg = LoadConfigFrom(guardsPath);

            var lockedPids = GetNormalizedList(cfg, "read_only_pids");
            if (lockedPids.Any(p => string.Equals(p, pid.ToString(), StringComparison.OrdinalIgnoreCase)))
            {
                throw new GuardViolationException(
                    "READ_ONLY_GUARD",
                    $"Revit instance PID {pid} is locked read-only by {guardsPath}.",
                    hint: $"Run 'bimmux guard unlock --pid {pid}' to allow writes, or use read-only commands (pull/plan/export).",
                    context: new Dictionary<string, object>(StringComparer.Ordinal) { ["pid"] = pid });
            }

            var lockedVers = GetNormalizedList(cfg, "read_only_versions");
            if (!string.IsNullOrEmpty(revitVersion) &&
                lockedVers.Any(v => string.Equals(v, revitVersion, StringComparison.OrdinalIgnoreCase)))
            {
                throw new GuardViolationException(
                    "READ_ONLY_GUARD",
                    $"Revit {revitVersion} is locked read-only by {guardsPath}.",
                    hint: $"Run 'bimmux guard unlock --revit {revitVersion}' to allow writes.",
                    context: new Dictionary<string, object>(StringComparer.Ordinal) { ["revit_version"] = revitVersion });
            }

            string title = docTitle ?? string.Empty;
            string path = docPath ?? string.Empty;
            if (!string.IsNullOrEmpty(title) || !string.IsNullOrEmpty(path))
            {
                foreach (var pat in GetNormalizedList(cfg, "read_only_docs"))
                {
                    if (MatchesPattern(title, pat) || MatchesPattern(path, pat))
                    {
                        throw new GuardViolationException(
                            "READ_ONLY_GUARD",
                            $"Document '{title}' matches read-only guard rule '{pat}' in {guardsPath}. Mutating RPC aborted.",
                            hint: $"Run 'bimmux guard unlock --doc-pattern \"{pat}\"' to allow writes, or use read-only commands (pull/plan/export).",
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
            return IsProtectedAt(
                GuardsFilePath,
                doc?.Title,
                doc?.PathName,
                doc != null && doc.IsReadOnly,
                pid,
                revitVersion,
                out reason);
        }

        internal static bool IsProtectedAt(
            string guardsPath,
            string docTitle,
            string docPath,
            bool docIsReadOnly,
            int pid,
            string revitVersion,
            out string reason)
        {
            try
            {
                AssertWritableAt(guardsPath, docTitle, docPath, docIsReadOnly, pid, revitVersion);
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

        private static GuardViolationException CorruptGuardsException(string path, string detail)
        {
            return new GuardViolationException(
                "GUARDS_FILE_CORRUPT",
                $"Corrupt guards file '{path}': {detail}.",
                hint: CorruptHint,
                context: new Dictionary<string, object>(StringComparer.Ordinal) { ["path"] = path ?? string.Empty });
        }

        private static GuardViolationException UnreadableGuardsException(string path, string detail)
        {
            return new GuardViolationException(
                "GUARDS_FILE_UNREADABLE",
                $"Failed reading guards file '{path}': {detail}.",
                hint: UnreadableHint,
                context: new Dictionary<string, object>(StringComparer.Ordinal) { ["path"] = path ?? string.Empty });
        }

        private static bool IsTransientSharingError(IOException ex)
        {
            int code = ex.HResult & 0xFFFF;
            return code == 32 || code == 33;
        }

        private static T RetryTransientIo<T>(Func<T> op)
        {
            var sw = Stopwatch.StartNew();
            int delayMs = 2;
            while (true)
            {
                try
                {
                    return op();
                }
                catch (IOException ex) when (IsTransientSharingError(ex) && sw.ElapsedMilliseconds < 2000)
                {
                    Thread.Sleep(delayMs);
                    delayMs = Math.Min(delayMs * 2, 50);
                }
            }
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

        private static Dictionary<string, object> ValidateAndNormalizeConfig(
            Dictionary<string, object> raw,
            string path)
        {
            var res = EmptyConfig();
            foreach (var key in GuardKeys)
            {
                if (!raw.TryGetValue(key, out var val))
                    continue;

                if (!(val is IList<object> rawList))
                    throw CorruptGuardsException(path, $"'{key}' must be a JSON array of strings");

                var items = new List<object>(rawList.Count);
                var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                foreach (var item in rawList)
                {
                    if (!(item is string s))
                        throw CorruptGuardsException(path, $"'{key}' entries must all be strings");

                    var trimmed = s.Trim();
                    if (!string.IsNullOrEmpty(trimmed) && seen.Add(trimmed))
                        items.Add(trimmed);
                }
                res[key] = items;
            }
            return res;
        }

        private static List<string> GetNormalizedList(Dictionary<string, object> dict, string key)
        {
            var list = new List<string>();
            if (dict == null || !dict.TryGetValue(key, out var val) || !(val is IList<object> raw))
                return list;
            foreach (var item in raw)
            {
                if (item is string s && !string.IsNullOrWhiteSpace(s))
                    list.Add(s.Trim());
            }
            return list;
        }
    }
}
