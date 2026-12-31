using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Text;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Thread-safe instance discovery metadata persisted at %LOCALAPPDATA%\bimmux\instances\<pid>.json
    /// plus append-only daemon diagnostics log.
    /// </summary>
    internal sealed class InstanceRegistry
    {
        public const string SchemaVersion = "0.1";
        public const int ProtocolVersion = 1;
        public static readonly string DaemonVersion = ResolveDaemonVersion();

        private static string ResolveDaemonVersion()
        {
            var attr = (System.Reflection.AssemblyInformationalVersionAttribute)
                Attribute.GetCustomAttribute(
                    typeof(InstanceRegistry).Assembly,
                    typeof(System.Reflection.AssemblyInformationalVersionAttribute));
            if (attr != null && !string.IsNullOrWhiteSpace(attr.InformationalVersion))
            {
                var clean = attr.InformationalVersion.Split('+')[0].Trim();
                if (!string.IsNullOrEmpty(clean)) return clean;
            }
            var ver = typeof(InstanceRegistry).Assembly.GetName().Version;
            return ver != null ? $"{ver.Major}.{ver.Minor}.{ver.Build}" : "0.9.3";
        }

#if NET8_0_OR_GREATER
        public const string TargetFramework = "net8.0-windows";
#else
        public const string TargetFramework = "net48";
#endif

        private const long MaxLogBytes = 5 * 1024 * 1024;
        private const int MaxLogBackups = 3;

        private readonly object _lock = new object();
        private readonly string _rootDir;
        private readonly string _instancesDir;
        private readonly string _instanceFile;
        private readonly string _logFile;
        private readonly string _eventsFile;
        private readonly Stopwatch _uptime = Stopwatch.StartNew();

        public int Pid { get; }
        public string PipeName { get; }
        public string StartedAtUtc { get; }
        public string RevitVersion { get { lock (_lock) return _revitVersion; } }
        public string ActiveDocument { get { lock (_lock) return _activeDocument ?? string.Empty; } }

        private string _revitVersion = string.Empty;
        private string _revitBuild = string.Empty;
        private string _revitName = string.Empty;
        private bool _initialized;
        private string _activeDocument;
        private List<string> _openDocuments = new List<string>();

        public InstanceRegistry()
            : this(Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "bimmux"))
        {
        }

        internal InstanceRegistry(string rootDir)
        {
            Pid = Process.GetCurrentProcess().Id;
            PipeName = "bimmux-revit-" + Pid;
            StartedAtUtc = DateTime.UtcNow.ToString("O");

            _rootDir = rootDir;
            _instancesDir = Path.Combine(_rootDir, "instances");
            _instanceFile = Path.Combine(_instancesDir, Pid + ".json");
            _logFile = Path.Combine(_rootDir, "daemon.log");
            _eventsFile = Path.Combine(_rootDir, "events.jsonl");

            Directory.CreateDirectory(_instancesDir);
        }

        public void SetRevitInfo(string version, string build, string name)
        {
            lock (_lock)
            {
                _revitVersion = version ?? string.Empty;
                _revitBuild = build ?? string.Empty;
                _revitName = name ?? string.Empty;
            }
            Flush();
        }

        public void SetInitialized(bool initialized)
        {
            lock (_lock)
            {
                _initialized = initialized;
            }
            Flush();
        }

        /// <summary>
        /// Picks the active document title. Only view activation makes a document active; opening, creating or saving
        /// one keeps the current document while it is still open and otherwise falls back to that document.
        /// </summary>
        internal static string ResolveActiveDocument(
            string activatedTitle,
            string currentTitle,
            string candidateTitle,
            IList<string> openTitles)
        {
            if (!string.IsNullOrEmpty(activatedTitle))
                return activatedTitle;
            if (!string.IsNullOrEmpty(currentTitle) && openTitles.Contains(currentTitle))
                return currentTitle;
            if (!string.IsNullOrEmpty(candidateTitle) && openTitles.Contains(candidateTitle))
                return candidateTitle;
            return openTitles.Count > 0 ? openTitles[0] : null;
        }

        public void UpdateDocuments(string activeDocument, List<string> openDocuments)
        {
            lock (_lock)
            {
                _activeDocument = activeDocument;
                _openDocuments = openDocuments ?? new List<string>();
            }
            Flush();
        }

        public Dictionary<string, object> BuildSnapshot(bool includeUptime)
        {
            lock (_lock)
            {
                var map = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["schema_version"] = SchemaVersion,
                    ["protocol_version"] = ProtocolVersion,
                    ["pid"] = Pid,
                    ["pipe_name"] = PipeName,
                    ["daemon_version"] = DaemonVersion,
                    ["target_framework"] = TargetFramework,
                    ["revit_version"] = _revitVersion,
                    ["revit_build"] = _revitBuild,
                    ["revit_name"] = _revitName,
                    ["started_at"] = StartedAtUtc,
                    ["initialized"] = _initialized,
                    ["active_document"] = _activeDocument,
                    ["open_documents"] = new List<string>(_openDocuments),
                    ["open_documents_count"] = _openDocuments.Count
                };
                if (includeUptime)
                    map["uptime_ms"] = _uptime.ElapsedMilliseconds;
                return map;
            }
        }

        public void Flush()
        {
            try
            {
                var json = JsonCodec.Serialize(BuildSnapshot(includeUptime: false));
                var tmp = _instanceFile + ".tmp";
                File.WriteAllText(tmp, json, new UTF8Encoding(encoderShouldEmitUTF8Identifier: false));
                if (File.Exists(_instanceFile))
                    File.Delete(_instanceFile);
                File.Move(tmp, _instanceFile);
            }
            catch (Exception ex)
            {
                Log("WARN flush discovery failed: " + ex.Message);
            }
        }

        public void Cleanup()
        {
            try
            {
                if (File.Exists(_instanceFile))
                    File.Delete(_instanceFile);
            }
            catch
            {
                // Best-effort cleanup on shutdown.
            }
        }

        public void Log(string message)
        {
            try
            {
                lock (_lock)
                {
                    RotateIfNeeded(_logFile);
                    var line = $"{DateTime.UtcNow:O} [pid:{Pid} {TargetFramework}] {message}{Environment.NewLine}";
                    File.AppendAllText(_logFile, line, new UTF8Encoding(encoderShouldEmitUTF8Identifier: false));
                }
            }
            catch
            {
                // Never throw from logging inside Revit process.
            }
        }

        public void LogEvent(Dictionary<string, object> evt)
        {
            if (evt == null) return;
            try
            {
                lock (_lock)
                {
                    RotateIfNeeded(_eventsFile);
                    evt["ts"] = DateTime.UtcNow.ToString("O");
                    evt["source"] = "revit-daemon";
                    evt["pid"] = Pid;
                    evt["revit_version"] = _revitVersion;
                    evt["target_framework"] = TargetFramework;
                    if (!evt.ContainsKey("doc") || string.IsNullOrEmpty(Convert.ToString(evt["doc"])))
                        evt["doc"] = _activeDocument ?? string.Empty;
                    var line = JsonCodec.Serialize(evt) + "\n";
                    File.AppendAllText(_eventsFile, line, new UTF8Encoding(encoderShouldEmitUTF8Identifier: false));
                }
            }
            catch
            {
                // Never throw from audit logging inside Revit process.
            }
        }

        private static void RotateIfNeeded(string path)
        {
            try
            {
                var fi = new FileInfo(path);
                if (!fi.Exists || fi.Length < MaxLogBytes) return;

                for (int i = MaxLogBackups; i >= 1; i--)
                {
                    string src = i == 1 ? path : $"{path}.{i - 1}";
                    string dst = $"{path}.{i}";
                    if (File.Exists(dst)) File.Delete(dst);
                    if (File.Exists(src)) File.Move(src, dst);
                }
            }
            catch
            {
                // Best-effort rotation; ignore contention across simultaneous Revit instances.
            }
        }
    }
}
