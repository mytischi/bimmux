using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.ApplicationServices;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Events;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed snapshot of the last element being processed during an apply batch,
    /// included in <c>REVIT_TRANSACTION_ROLLED_BACK</c> error context as a fallback when
    /// Revit rolls back without emitting a failure description.
    /// </summary>
    internal sealed class LastElementContext
    {
        public string SyncKey { get; set; }
        public string Kind { get; set; }
        public int Index { get; set; }
        public int Total { get; set; }

        public Dictionary<string, object> ToDictionary()
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = SyncKey ?? string.Empty,
                ["kind"] = Kind ?? string.Empty,
                ["index"] = Index,
                ["total"] = Total
            };
        }
    }

    /// <summary>
    /// Pure-managed representation of a single Revit failure message captured before
    /// resolution or rollback, including failing + additional element IDs, resolution
    /// caption, and pre-rollback resolved <c>sync_key</c>s.
    /// </summary>
    internal sealed class FailureRecord
    {
        public string Source { get; set; } = "revit_failure_preprocessor";
        public string Severity { get; set; } = "error";
        public string FailureId { get; set; } = string.Empty;
        public string Message { get; set; } = string.Empty;
        public List<long> ElementIds { get; set; } = new List<long>();
        public string ResolutionCaption { get; set; } = string.Empty;
        public string Action { get; set; } = "recorded";
        public List<string> SyncKeys { get; set; } = new List<string>();

        public bool IsErrorSeverity =>
            !string.Equals(Severity, "warning", StringComparison.OrdinalIgnoreCase) &&
            !string.Equals(Severity, "none", StringComparison.OrdinalIgnoreCase);

        public Dictionary<string, object> ToDictionary(Func<long, string> fallbackSyncKeyResolver = null)
        {
            var resolvedKeys = new List<string>();
            if (SyncKeys != null)
            {
                foreach (var sk in SyncKeys)
                {
                    if (!string.IsNullOrEmpty(sk) && !resolvedKeys.Contains(sk, StringComparer.Ordinal))
                        resolvedKeys.Add(sk);
                }
            }

            if (fallbackSyncKeyResolver != null && ElementIds != null)
            {
                foreach (var id in ElementIds)
                {
                    string sk = null;
                    try { sk = fallbackSyncKeyResolver(id); } catch { }
                    if (!string.IsNullOrEmpty(sk) && !resolvedKeys.Contains(sk, StringComparer.Ordinal))
                        resolvedKeys.Add(sk);
                }
            }

            var dict = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = Source ?? string.Empty,
                ["severity"] = Severity ?? string.Empty,
                ["failure_id"] = FailureId ?? string.Empty,
                ["message"] = Message ?? string.Empty,
                ["element_ids"] = ElementIds != null ? new List<long>(ElementIds) : new List<long>(),
                ["resolution_caption"] = ResolutionCaption ?? string.Empty,
                ["action"] = Action ?? string.Empty
            };

            if (resolvedKeys.Count > 0)
            {
                dict["sync_keys"] = resolvedKeys;
                dict["sync_key"] = resolvedKeys[0];
            }

            return dict;
        }
    }

    /// <summary>
    /// Pure-managed accumulator and deduplicator for Revit failures observed across both
    /// <see cref="IFailuresPreprocessor"/> and <c>Application.FailuresProcessing</c>.
    /// Resolves <c>sync_key</c>s immediately while elements and in-flight ID maps are still valid
    /// (before Revit rolls back and invalidates newly created <see cref="ElementId"/>s).
    /// </summary>
    internal sealed class FailureCollector
    {
        private readonly object _lock = new object();
        private readonly Func<long, string> _resolveSyncKey;
        private readonly List<FailureRecord> _all = new List<FailureRecord>();
        private readonly List<FailureRecord> _errors = new List<FailureRecord>();
        private readonly List<FailureRecord> _warnings = new List<FailureRecord>();
        private readonly Dictionary<string, FailureRecord> _byDedupKey = new Dictionary<string, FailureRecord>(StringComparer.Ordinal);

        public FailureCollector(Func<long, string> resolveSyncKey = null)
        {
            _resolveSyncKey = resolveSyncKey;
        }

        public int Count
        {
            get { lock (_lock) { return _all.Count; } }
        }

        public List<FailureRecord> GetAllRecords()
        {
            lock (_lock) { return new List<FailureRecord>(_all); }
        }

        public List<FailureRecord> GetErrorRecords()
        {
            lock (_lock) { return new List<FailureRecord>(_errors); }
        }

        public List<FailureRecord> GetWarningRecords()
        {
            lock (_lock) { return new List<FailureRecord>(_warnings); }
        }

        public static string BuildDedupKey(string failureId, string message, IEnumerable<long> elementIds)
        {
            string fid = (failureId ?? string.Empty).Trim().ToLowerInvariant();
            string msg = (message ?? string.Empty).Trim();
            string idsPart = string.Empty;
            if (elementIds != null)
            {
                var sorted = elementIds.Distinct().OrderBy(id => id).ToArray();
                if (sorted.Length > 0)
                    idsPart = string.Join(",", sorted);
            }
            return $"{fid}|{msg}|{idsPart}";
        }

        public static List<long> CombineElementIds(IEnumerable<long> failingIds, IEnumerable<long> additionalIds)
        {
            var combined = new List<long>();
            var seen = new HashSet<long>();
            if (failingIds != null)
            {
                foreach (var id in failingIds)
                {
                    if (seen.Add(id))
                        combined.Add(id);
                }
            }
            if (additionalIds != null)
            {
                foreach (var id in additionalIds)
                {
                    if (seen.Add(id))
                        combined.Add(id);
                }
            }
            return combined;
        }

        public static List<string> ResolveSyncKeys(IEnumerable<long> elementIds, Func<long, string> resolver)
        {
            var keys = new List<string>();
            if (elementIds == null || resolver == null)
                return keys;

            foreach (var id in elementIds)
            {
                string sk = null;
                try { sk = resolver(id); } catch { }
                if (!string.IsNullOrEmpty(sk) && !keys.Contains(sk, StringComparer.Ordinal))
                    keys.Add(sk);
            }
            return keys;
        }

        public bool Record(
            string source,
            string severity,
            string failureId,
            string message,
            IEnumerable<long> failingElementIds,
            IEnumerable<long> additionalElementIds = null,
            string resolutionCaption = null,
            string action = "recorded",
            IEnumerable<string> preResolvedSyncKeys = null)
        {
            var elementIds = CombineElementIds(failingElementIds, additionalElementIds);
            var syncKeys = new List<string>();
            if (preResolvedSyncKeys != null)
            {
                foreach (var sk in preResolvedSyncKeys)
                {
                    if (!string.IsNullOrEmpty(sk) && !syncKeys.Contains(sk, StringComparer.Ordinal))
                        syncKeys.Add(sk);
                }
            }

            var rec = new FailureRecord
            {
                Source = string.IsNullOrWhiteSpace(source) ? "revit_failure_preprocessor" : source,
                Severity = string.IsNullOrWhiteSpace(severity) ? "error" : severity.Trim().ToLowerInvariant(),
                FailureId = failureId ?? string.Empty,
                Message = message ?? string.Empty,
                ElementIds = elementIds,
                ResolutionCaption = resolutionCaption ?? string.Empty,
                Action = string.IsNullOrWhiteSpace(action) ? "recorded" : action,
                SyncKeys = syncKeys
            };
            return Record(rec);
        }

        public bool Record(FailureRecord record)
        {
            if (record == null)
                return false;

            record.ElementIds ??= new List<long>();
            record.SyncKeys ??= new List<string>();
            record.FailureId ??= string.Empty;
            record.Message ??= string.Empty;
            record.ResolutionCaption ??= string.Empty;
            record.Severity = string.IsNullOrWhiteSpace(record.Severity)
                ? "error"
                : record.Severity.Trim().ToLowerInvariant();

            if (_resolveSyncKey != null && record.ElementIds.Count > 0)
            {
                foreach (var sk in ResolveSyncKeys(record.ElementIds, _resolveSyncKey))
                {
                    if (!record.SyncKeys.Contains(sk, StringComparer.Ordinal))
                        record.SyncKeys.Add(sk);
                }
            }

            string key = BuildDedupKey(record.FailureId, record.Message, record.ElementIds);
            lock (_lock)
            {
                if (_byDedupKey.TryGetValue(key, out var existing))
                {
                    foreach (var sk in record.SyncKeys)
                    {
                        if (!string.IsNullOrEmpty(sk) && !existing.SyncKeys.Contains(sk, StringComparer.Ordinal))
                            existing.SyncKeys.Add(sk);
                    }
                    if (string.IsNullOrEmpty(existing.ResolutionCaption) && !string.IsNullOrEmpty(record.ResolutionCaption))
                        existing.ResolutionCaption = record.ResolutionCaption;
                    if (string.Equals(existing.Action, "observed_in_failures_processing", StringComparison.Ordinal) &&
                        !string.IsNullOrEmpty(record.Action) &&
                        !string.Equals(record.Action, "observed_in_failures_processing", StringComparison.Ordinal))
                    {
                        existing.Action = record.Action;
                    }
                    if (!existing.IsErrorSeverity && record.IsErrorSeverity)
                    {
                        existing.Severity = record.Severity;
                        _warnings.Remove(existing);
                        if (!_errors.Contains(existing))
                            _errors.Add(existing);
                    }
                    return false;
                }

                _byDedupKey[key] = record;
                _all.Add(record);
                if (record.IsErrorSeverity)
                    _errors.Add(record);
                else
                    _warnings.Add(record);
                return true;
            }
        }

        public List<Dictionary<string, object>> GetWarningDicts(Func<long, string> fallbackResolver = null)
        {
            lock (_lock)
            {
                return _all.Select(r => r.ToDictionary(fallbackResolver)).ToList();
            }
        }

        /// <summary>
        /// Returns captured error/corruption records for a rolled-back transaction.
        /// If Revit rolled back without reporting any Error-severity record (only Warnings),
        /// falls back to returning those captured warnings so <c>error.context.failures</c>
        /// is not silently empty.
        /// </summary>
        public List<Dictionary<string, object>> GetRollbackFailureDicts(Func<long, string> fallbackResolver = null)
        {
            lock (_lock)
            {
                var source = _errors.Count > 0 ? _errors : _warnings;
                return source.Select(r => r.ToDictionary(fallbackResolver)).ToList();
            }
        }

        /// <summary>
        /// Merges additional failure dictionaries into an existing list, deduplicating by
        /// <c>(failure_id, message, element_ids)</c>.
        /// </summary>
        public static List<Dictionary<string, object>> MergeFailureDicts(
            IReadOnlyList<Dictionary<string, object>> primary,
            IReadOnlyList<Dictionary<string, object>> secondary)
        {
            var merged = new List<Dictionary<string, object>>();
            var seen = new HashSet<string>(StringComparer.Ordinal);

            void AddAll(IReadOnlyList<Dictionary<string, object>> items)
            {
                if (items == null) return;
                foreach (var item in items)
                {
                    if (item == null) continue;
                    string fid = JsonCodec.GetString(item, "failure_id", string.Empty);
                    string msg = JsonCodec.GetString(item, "message", string.Empty);
                    var ids = ExtractLongList(item, "element_ids");
                    string key = BuildDedupKey(fid, msg, ids);
                    if (seen.Add(key))
                        merged.Add(new Dictionary<string, object>(item, StringComparer.Ordinal));
                }
            }

            AddAll(primary);
            AddAll(secondary);
            return merged;
        }

        internal static List<long> ExtractLongList(Dictionary<string, object> dict, string key)
        {
            var result = new List<long>();
            if (dict == null || !dict.TryGetValue(key, out var raw) || !(raw is System.Collections.IEnumerable seq))
                return result;

            foreach (var item in seq)
            {
                try { result.Add(Convert.ToInt64(item)); } catch { }
            }
            return result;
        }

        public void Reset()
        {
            lock (_lock)
            {
                _all.Clear();
                _errors.Clear();
                _warnings.Clear();
                _byDedupKey.Clear();
            }
        }
    }

    /// <summary>
    /// Pure-managed thread-local isolation counter shared by <see cref="FailuresProcessingScope"/>
    /// so outer application-level listeners yield while an isolated inner transaction or dry-run
    /// bisect probe scope is active.
    /// </summary>
    internal static class FailureScopeIsolation
    {
        [ThreadStatic]
        private static int _isolatedDepth;

        internal static bool IsIsolatedInnerScopeActive => _isolatedDepth > 0;

        internal static bool ShouldYieldToInnerScope(bool yieldToIsolatedInnerScopes)
        {
            return yieldToIsolatedInnerScopes && _isolatedDepth > 0;
        }

        internal static IDisposable EnterIsolatedScope()
        {
            _isolatedDepth++;
            return new Token();
        }

        private sealed class Token : IDisposable
        {
            private bool _disposed;

            public void Dispose()
            {
                if (_disposed)
                    return;
                _disposed = true;
                if (_isolatedDepth > 0)
                    _isolatedDepth--;
            }
        }
    }

    /// <summary>
    /// Scoped subscription to <c>Application.FailuresProcessing</c> used as a belt-and-suspenders
    /// capture alongside <see cref="IFailuresPreprocessor"/> when Revit fires failures outside a
    /// single transaction preprocessor (e.g. during <c>SubTransaction</c>, <c>TransactionGroup.Assimilate</c>,
    /// or updater callbacks).
    /// </summary>
    internal sealed class FailuresProcessingScope : IDisposable
    {
        private readonly Application _app;
        private readonly Document _doc;
        private readonly FailureCollector _collector;
        private readonly Func<long, string> _resolveSyncKey;
        private readonly IDisposable _isolationToken;
        private readonly bool _yieldToIsolatedInnerScopes;
        private bool _disposed;

        public FailuresProcessingScope(
            Application app,
            Document doc,
            FailureCollector collector,
            Func<long, string> resolveSyncKey = null,
            bool isolateFromOuterScopes = false,
            bool yieldToIsolatedInnerScopes = false)
        {
            _app = app;
            _doc = doc;
            _collector = collector;
            _resolveSyncKey = resolveSyncKey;
            _yieldToIsolatedInnerScopes = yieldToIsolatedInnerScopes;

            if (isolateFromOuterScopes)
                _isolationToken = FailureScopeIsolation.EnterIsolatedScope();

            if (_app != null && _collector != null)
            {
                _app.FailuresProcessing += OnFailuresProcessing;
            }
        }

        private void OnFailuresProcessing(object sender, FailuresProcessingEventArgs e)
        {
            if (_disposed || _collector == null || e == null)
                return;

            if (FailureScopeIsolation.ShouldYieldToInnerScope(_yieldToIsolatedInnerScopes))
                return;

            try
            {
                var accessor = e.GetFailuresAccessor();
                if (accessor == null)
                    return;

                Document failureDoc = null;
                try { failureDoc = accessor.GetDocument(); } catch { }
                if (_doc != null)
                {
                    if (failureDoc != null && !failureDoc.Equals(_doc))
                        return;
                }
                else if (failureDoc != null && failureDoc.IsFamilyDocument)
                {
                    // Never capture failures from temporary/background .rfa family documents in an unscoped outer listener.
                    return;
                }

                var messages = accessor.GetFailureMessages();
                if (messages == null || messages.Count == 0)
                    return;

                foreach (var fma in messages)
                {
                    if (fma == null)
                        continue;
                    var rec = BimmuxFailuresPreprocessor.ReadFailureMessageAccessor(
                        fma,
                        failureDoc ?? _doc,
                        source: "revit_failures_processing",
                        resolveSyncKey: _resolveSyncKey,
                        action: "observed_in_failures_processing");
                    _collector.Record(rec);
                }
            }
            catch
            {
                // Never allow observer errors to disrupt Revit's failure pipeline.
            }
        }

        public void Dispose()
        {
            if (_disposed)
                return;
            _disposed = true;
            try { _isolationToken?.Dispose(); } catch { }
            if (_app != null && _collector != null)
            {
                try { _app.FailuresProcessing -= OnFailuresProcessing; } catch { }
            }
        }
    }

    /// <summary>
    /// Automatically suppresses non-critical Revit warnings during bimmux transactions
    /// and collects all warnings/errors/document-corruption failures (including additional
    /// element IDs, resolution captions, and pre-rollback sync keys) as structured records.
    /// </summary>
    internal sealed class BimmuxFailuresPreprocessor : IFailuresPreprocessor
    {
        private readonly bool _autoResolveErrors;
        private readonly FailureCollector _collector;
        private readonly Func<long, string> _resolveSyncKey;

        public List<Dictionary<string, object>> CapturedWarnings { get; } = new List<Dictionary<string, object>>();
        public List<Dictionary<string, object>> CapturedErrors { get; } = new List<Dictionary<string, object>>();

        public BimmuxFailuresPreprocessor(
            bool autoResolveErrors = false,
            FailureCollector collector = null,
            Func<long, string> resolveSyncKey = null)
        {
            _autoResolveErrors = autoResolveErrors;
            _collector = collector;
            _resolveSyncKey = resolveSyncKey;
        }

        private static T SafeGet<T>(Func<T> getter, T fallback)
        {
            try { return getter(); } catch { return fallback; }
        }

        /// <summary>
        /// Reads all diagnostic fields from <paramref name="fma"/> BEFORE any call to
        /// <c>DeleteWarning</c>, <c>ResolveFailure</c>, or rollback invalidates the accessor
        /// or removes newly created elements from <paramref name="doc"/>.
        /// </summary>
        internal static FailureRecord ReadFailureMessageAccessor(
            FailureMessageAccessor fma,
            Document doc,
            string source,
            Func<long, string> resolveSyncKey,
            string action)
        {
            var severity = SafeGet(() => fma.GetSeverity(), FailureSeverity.Error);
            string failureId = SafeGet(() => fma.GetFailureDefinitionId()?.Guid.ToString(), string.Empty) ?? string.Empty;
            string message = SafeGet(() => fma.GetDescriptionText(), string.Empty) ?? string.Empty;

            var failingIds = new List<long>();
            var rawFailing = SafeGet(() => fma.GetFailingElementIds(), null);
            if (rawFailing != null)
            {
                foreach (var id in rawFailing)
                    failingIds.Add(id.Value);
            }

            var additionalIds = new List<long>();
            var rawAdditional = SafeGet(() => fma.GetAdditionalElementIds(), null);
            if (rawAdditional != null)
            {
                foreach (var id in rawAdditional)
                    additionalIds.Add(id.Value);
            }

            var allIds = FailureCollector.CombineElementIds(failingIds, additionalIds);

            string resolutionCaption = string.Empty;
            if (SafeGet(() => fma.HasResolutions(), false))
            {
                resolutionCaption = SafeGet(() => fma.GetDefaultResolutionCaption(), string.Empty) ?? string.Empty;
                if (string.IsNullOrWhiteSpace(resolutionCaption))
                {
                    var resType = SafeGet(() => fma.GetCurrentResolutionType(), FailureResolutionType.Invalid);
                    if (resType != FailureResolutionType.Invalid)
                        resolutionCaption = resType.ToString();
                }
            }

            var resolvedSyncKeys = new List<string>();
            foreach (var eidVal in allIds)
            {
                string sk = null;
                if (resolveSyncKey != null)
                {
                    try { sk = resolveSyncKey(eidVal); } catch { }
                }
                if (string.IsNullOrEmpty(sk) && doc != null)
                {
                    try
                    {
                        var elem = doc.GetElement(new ElementId(eidVal));
                        if (elem != null && elem.IsValidObject)
                            sk = ElementTracker.TryRead(elem)?.SyncKey;
                    }
                    catch { }
                }
                if (!string.IsNullOrEmpty(sk) && !resolvedSyncKeys.Contains(sk, StringComparer.Ordinal))
                    resolvedSyncKeys.Add(sk);
            }

            return new FailureRecord
            {
                Source = source ?? "revit_failure_preprocessor",
                Severity = severity.ToString().ToLowerInvariant(),
                FailureId = failureId,
                Message = message,
                ElementIds = allIds,
                ResolutionCaption = resolutionCaption,
                Action = action ?? "recorded",
                SyncKeys = resolvedSyncKeys
            };
        }

        public FailureProcessingResult PreprocessFailures(FailuresAccessor failuresAccessor)
        {
            var messages = failuresAccessor.GetFailureMessages();
            if (messages == null || messages.Count == 0)
                return FailureProcessingResult.Continue;

            Document doc = SafeGet(() => failuresAccessor.GetDocument(), null);
            bool hasUnresolvedError = false;

            foreach (var fma in messages)
            {
                if (fma == null)
                    continue;

                // Read everything first: a message is no longer valid after DeleteWarning or ResolveFailure, reading it
                // then throws, and Revit rolls the whole transaction back because of one harmless warning.
                var severity = SafeGet(() => fma.GetSeverity(), FailureSeverity.Error);
                bool hasResolutions = SafeGet(() => fma.HasResolutions(), false);
                var record = ReadFailureMessageAccessor(
                    fma,
                    doc,
                    source: "revit_failure_preprocessor",
                    resolveSyncKey: _resolveSyncKey,
                    action: "recorded");

                string actionTaken = "recorded";

                if (severity == FailureSeverity.Warning)
                {
                    try
                    {
                        failuresAccessor.DeleteWarning(fma);
                        actionTaken = "deleted_warning";
                    }
                    catch
                    {
                        actionTaken = "warning_not_deletable";
                    }
                }
                else if (severity == FailureSeverity.Error)
                {
                    if (_autoResolveErrors && hasResolutions)
                    {
                        try
                        {
                            failuresAccessor.ResolveFailure(fma);
                            actionTaken = "resolved_error";
                        }
                        catch
                        {
                            hasUnresolvedError = true;
                            actionTaken = "rollback_required";
                        }
                    }
                    else
                    {
                        hasUnresolvedError = true;
                        actionTaken = "rollback_required";
                    }
                }
                else if (severity == FailureSeverity.DocumentCorruption)
                {
                    hasUnresolvedError = true;
                    actionTaken = "rollback_required_corruption";
                }
                else if (severity != FailureSeverity.None)
                {
                    hasUnresolvedError = true;
                    actionTaken = "rollback_required";
                }

                record.Action = actionTaken;
                _collector?.Record(record);

                var dict = record.ToDictionary(_resolveSyncKey);
                CapturedWarnings.Add(dict);
                if (record.IsErrorSeverity)
                    CapturedErrors.Add(dict);
            }

            if (hasUnresolvedError)
                return FailureProcessingResult.ProceedWithRollBack;

            return _autoResolveErrors
                ? FailureProcessingResult.ProceedWithCommit
                : FailureProcessingResult.Continue;
        }
    }
}
