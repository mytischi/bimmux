using System;
using System.Collections.Generic;
using System.Linq;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed structured record of a single failed element during <c>apply</c>.
    /// Zero RevitAPI references so all logic is unit-testable headlessly.
    /// </summary>
    internal sealed class ApplyFailedElement
    {
        public string SyncKey { get; set; } = string.Empty;
        public string Kind { get; set; } = string.Empty;
        public string Code { get; set; } = "REVIT_API_ERROR";
        public string Message { get; set; } = string.Empty;

        public Dictionary<string, object> ToDictionary()
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = SyncKey ?? string.Empty,
                ["kind"] = Kind ?? string.Empty,
                ["code"] = string.IsNullOrWhiteSpace(Code) ? "REVIT_API_ERROR" : Code,
                ["message"] = Message ?? string.Empty
            };
        }

        public Dictionary<string, object> ToResultDictionary(
            string hint = null,
            bool retryable = false,
            Dictionary<string, object> context = null)
        {
            var rec = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = SyncKey ?? string.Empty,
                ["kind"] = Kind ?? string.Empty,
                ["action"] = "failed",
                ["error_code"] = string.IsNullOrWhiteSpace(Code) ? "REVIT_API_ERROR" : Code,
                ["error"] = Message ?? string.Empty,
                ["retryable"] = retryable
            };
            if (!string.IsNullOrWhiteSpace(hint))
                rec["hint"] = hint;
            if (context != null && context.Count > 0)
                rec["context"] = context;
            return rec;
        }

        public Dictionary<string, object> ToWarningDictionary(
            string source = "bim_builder",
            string hint = null,
            bool retryable = false,
            Dictionary<string, object> context = null)
        {
            var rec = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = string.IsNullOrWhiteSpace(source) ? "bim_builder" : source,
                ["severity"] = "error",
                ["code"] = string.IsNullOrWhiteSpace(Code) ? "REVIT_API_ERROR" : Code,
                ["sync_key"] = SyncKey ?? string.Empty,
                ["kind"] = Kind ?? string.Empty,
                ["message"] = Message ?? string.Empty,
                ["retryable"] = retryable
            };
            if (!string.IsNullOrWhiteSpace(hint))
                rec["hint"] = hint;
            if (context != null && context.Count > 0)
                rec["context"] = context;
            return rec;
        }
    }

    /// <summary>
    /// Pure-managed replay plan produced after a commit-time rollback in <c>--keep-going</c> mode.
    /// Lists every isolated culprit, every dependent skipped with <c>HOST_FAILED</c>, and the clean
    /// element indices to replay inside a fresh committed transaction.
    /// </summary>
    internal sealed class KeepGoingReplayPlan
    {
        public bool NewCulpritsFound { get; set; }
        public HashSet<string> AllSkipSyncKeys { get; } = new HashSet<string>(StringComparer.Ordinal);
        public HashSet<string> AllFailedLevelNames { get; } = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        public List<ApplyFailedElement> AllFailedElements { get; } = new List<ApplyFailedElement>();
        public List<int> CleanElementIndices { get; } = new List<int>();
        public int CleanElementCount => CleanElementIndices.Count;
    }

    /// <summary>
    /// Pure-managed helpers for ARC-256 (Issue #142):
    /// - Full multi-element failure aggregation (<c>failed_elements[]</c>) in atomic default mode and <c>--keep-going</c> mode
    /// - Dependency-aware <c>HOST_FAILED</c> propagation when a host/parent/level fails
    /// - Commit-time rollback culprit extraction and replay planning for <c>--keep-going</c>
    /// Zero RevitAPI references.
    /// </summary>
    internal static class ApplyKeepGoingHelper
    {
        public const int MaxReplayRounds = 2;
        public const string HostFailedCode = "HOST_FAILED";
        public const string AtomicRollbackErrorCode = "APPLY_ROLLED_BACK";
        public const string KeepGoingHint =
            "Pass --keep-going to commit valid elements while skipping failures.";

        /// <summary>
        /// Returns true when a per-element exception represents a transaction-level rollback
        /// (e.g. thrown by <c>CommitActiveTransaction()</c> inside <c>RunOutsideTransaction</c>)
        /// and must propagate to the outer rollback-bisect/replay handler instead of being swallowed.
        /// </summary>
        public static bool IsTransactionRollbackException(Exception ex)
        {
            return ex is BimmuxException be &&
                string.Equals(be.ErrorCode, "REVIT_TRANSACTION_ROLLED_BACK", StringComparison.Ordinal);
        }

        public static HashSet<string> UnionKeys(ISet<string> a, ISet<string> b)
        {
            var merged = new HashSet<string>(StringComparer.Ordinal);
            if (a != null) merged.UnionWith(a);
            if (b != null) merged.UnionWith(b);
            return merged;
        }

        /// <summary>
        /// Returns true when a rolled-back slice with zero clean elements can short-circuit and return
        /// immediately: either all elements in the model were reached, or batching is enabled so the
        /// CLI resume loop will continue with the remaining elements. When batching is disabled and
        /// unvisited elements remain (<c>!batchEnabled &amp;&amp; batchProcessedEnd &lt; totalElements</c>),
        /// the caller must replay so remaining elements still execute and commit.
        /// </summary>
        public static bool CanShortCircuitAllFailedSlice(
            int cleanElementCount,
            bool batchEnabled,
            int batchProcessedEnd,
            int totalElements)
        {
            return cleanElementCount == 0 && (batchEnabled || batchProcessedEnd >= totalElements);
        }

        public static bool ComputePartialSuccess(
            int created,
            int updated,
            int adopted,
            int recreated,
            int failed)
        {
            return failed > 0 && (created + updated + adopted + recreated) > 0;
        }

        public static List<object> BuildFailedElementsPayload(IReadOnlyList<ApplyFailedElement> failedElements)
        {
            var list = new List<object>();
            if (failedElements == null)
                return list;
            foreach (var item in failedElements)
            {
                if (item != null)
                    list.Add(item.ToDictionary());
            }
            return list;
        }

        public static void AddOrUpdateFailedElement(
            List<ApplyFailedElement> list,
            ApplyFailedElement item)
        {
            if (list == null || item == null)
                return;

            string key = item.SyncKey ?? string.Empty;
            if (!string.IsNullOrEmpty(key))
            {
                for (int i = 0; i < list.Count; i++)
                {
                    if (string.Equals(list[i].SyncKey, key, StringComparison.Ordinal))
                    {
                        if (string.IsNullOrWhiteSpace(list[i].Kind) && !string.IsNullOrWhiteSpace(item.Kind))
                            list[i].Kind = item.Kind;
                        if (string.IsNullOrWhiteSpace(list[i].Message) && !string.IsNullOrWhiteSpace(item.Message))
                            list[i].Message = item.Message;
                        if (string.Equals(list[i].Code, "REVIT_API_ERROR", StringComparison.Ordinal) &&
                            !string.IsNullOrWhiteSpace(item.Code))
                            list[i].Code = item.Code;
                        return;
                    }
                }
            }

            list.Add(new ApplyFailedElement
            {
                SyncKey = key,
                Kind = item.Kind ?? string.Empty,
                Code = string.IsNullOrWhiteSpace(item.Code) ? "REVIT_API_ERROR" : item.Code,
                Message = item.Message ?? string.Empty
            });
        }

        public static ApplyFailedElement BuildHostFailedElement(
            string syncKey,
            string kind,
            string failedHostKey)
        {
            return new ApplyFailedElement
            {
                SyncKey = syncKey ?? string.Empty,
                Kind = kind ?? string.Empty,
                Code = HostFailedCode,
                Message = $"Skipped because host element '{failedHostKey}' failed."
            };
        }

        public static bool TryFindFailedDependency(
            Dictionary<string, object> element,
            ISet<string> failedSyncKeys,
            ISet<string> failedLevelNames,
            out string failedHostKey)
        {
            failedHostKey = null;
            if (element == null)
                return false;

            bool HasFailedKey(string candidate)
            {
                if (string.IsNullOrWhiteSpace(candidate) || failedSyncKeys == null || failedSyncKeys.Count == 0)
                    return false;
                return failedSyncKeys.Contains(candidate.Trim());
            }

            string hostKey = JsonCodec.GetString(element, "host_sync_key");
            if (HasFailedKey(hostKey))
            {
                failedHostKey = hostKey.Trim();
                return true;
            }

            string parentKey = JsonCodec.GetString(element, "parent_sync_key");
            if (HasFailedKey(parentKey))
            {
                failedHostKey = parentKey.Trim();
                return true;
            }

            if (element.TryGetValue("depends_on", out var depsObj) && depsObj is IList<object> depsList)
            {
                foreach (var dep in depsList)
                {
                    string depStr = Convert.ToString(dep);
                    if (HasFailedKey(depStr))
                    {
                        failedHostKey = depStr.Trim();
                        return true;
                    }
                }
            }

            if (failedLevelNames != null && failedLevelNames.Count > 0)
            {
                foreach (var field in new[] { "level", "base_level", "top_level" })
                {
                    string lvlName = JsonCodec.GetString(element, field);
                    if (!string.IsNullOrWhiteSpace(lvlName))
                    {
                        string trimmed = lvlName.Trim();
                        if (failedLevelNames.Contains(trimmed) || HasFailedKey(trimmed))
                        {
                            failedHostKey = trimmed;
                            return true;
                        }
                    }
                }
            }

            return false;
        }

        public static bool HasResolvedFailureSyncKeys(Dictionary<string, object> rollbackContext)
        {
            if (rollbackContext == null)
                return false;

            if (rollbackContext.TryGetValue("culprit_sync_keys", out var culpritsObj) &&
                culpritsObj is System.Collections.IEnumerable culpritsEnum)
            {
                foreach (var raw in culpritsEnum)
                {
                    if (!string.IsNullOrWhiteSpace(Convert.ToString(raw)))
                        return true;
                }
            }

            if (rollbackContext.TryGetValue("failures", out var failuresObj) &&
                failuresObj is System.Collections.IEnumerable failuresEnum)
            {
                foreach (var item in failuresEnum)
                {
                    if (!(item is Dictionary<string, object> f))
                        continue;
                    if (f.TryGetValue("sync_keys", out var sksObj) && sksObj is System.Collections.IEnumerable sksEnum)
                    {
                        foreach (var raw in sksEnum)
                        {
                            if (!string.IsNullOrWhiteSpace(Convert.ToString(raw)))
                                return true;
                        }
                    }
                    if (!string.IsNullOrWhiteSpace(JsonCodec.GetString(f, "sync_key")))
                        return true;
                }
            }

            return false;
        }

        public static List<ApplyFailedElement> ExtractFailedElementsFromRollbackContext(
            Dictionary<string, object> rollbackContext,
            IReadOnlyList<Dictionary<string, object>> elements,
            IReadOnlyList<ApplyFailedElement> priorFailedElements = null,
            LastElementContext lastElement = null)
        {
            var result = new List<ApplyFailedElement>();
            var kindBySyncKey = BuildKindBySyncKeyMap(elements);

            if (priorFailedElements != null)
            {
                foreach (var prev in priorFailedElements)
                    AddOrUpdateFailedElement(result, prev);
            }

            if (rollbackContext != null)
            {
                if (rollbackContext.TryGetValue("failed_elements", out var existingFailedObj) &&
                    existingFailedObj is System.Collections.IEnumerable existingFailedEnum)
                {
                    foreach (var raw in existingFailedEnum)
                    {
                        if (raw is Dictionary<string, object> d)
                        {
                            string sk = JsonCodec.GetString(d, "sync_key", string.Empty);
                            string kind = JsonCodec.GetString(d, "kind", string.Empty);
                            if (string.IsNullOrEmpty(kind) && !string.IsNullOrEmpty(sk) && kindBySyncKey.TryGetValue(sk, out var mappedKind))
                                kind = mappedKind;
                            AddOrUpdateFailedElement(result, new ApplyFailedElement
                            {
                                SyncKey = sk,
                                Kind = kind,
                                Code = JsonCodec.GetString(d, "code", "REVIT_TRANSACTION_ROLLED_BACK"),
                                Message = JsonCodec.GetString(d, "message", string.Empty)
                            });
                        }
                    }
                }

                if (rollbackContext.TryGetValue("bisect_culprits", out var culpritsObj) &&
                    culpritsObj is System.Collections.IEnumerable culpritsEnum)
                {
                    foreach (var raw in culpritsEnum)
                    {
                        if (!(raw is Dictionary<string, object> c))
                            continue;
                        string sk = JsonCodec.GetString(c, "sync_key", string.Empty);
                        if (string.IsNullOrWhiteSpace(sk))
                            continue;
                        string kind = JsonCodec.GetString(c, "kind", string.Empty);
                        if (string.IsNullOrEmpty(kind) && kindBySyncKey.TryGetValue(sk, out var mappedKind))
                            kind = mappedKind;
                        string msg = JsonCodec.GetString(c, "error_message", string.Empty);
                        if (string.IsNullOrWhiteSpace(msg))
                            msg = ExtractFirstFailureMessage(c);
                        if (string.IsNullOrWhiteSpace(msg))
                            msg = "Revit transaction rolled back on this element.";

                        AddOrUpdateFailedElement(result, new ApplyFailedElement
                        {
                            SyncKey = sk,
                            Kind = kind,
                            Code = "REVIT_TRANSACTION_ROLLED_BACK",
                            Message = msg
                        });
                    }
                }

                if (rollbackContext.TryGetValue("failures", out var failuresObj) &&
                    failuresObj is System.Collections.IEnumerable failuresEnum)
                {
                    foreach (var raw in failuresEnum)
                    {
                        if (!(raw is Dictionary<string, object> f))
                            continue;
                        string msg = JsonCodec.GetString(f, "message", string.Empty);
                        if (string.IsNullOrWhiteSpace(msg))
                            msg = "Revit transaction rolled back.";

                        var keys = ExtractSyncKeysFromFailureDict(f);
                        foreach (var sk in keys)
                        {
                            kindBySyncKey.TryGetValue(sk, out var mappedKind);
                            AddOrUpdateFailedElement(result, new ApplyFailedElement
                            {
                                SyncKey = sk,
                                Kind = mappedKind ?? string.Empty,
                                Code = "REVIT_TRANSACTION_ROLLED_BACK",
                                Message = msg
                            });
                        }
                    }
                }
            }

            if (result.Count == 0 && lastElement != null && !string.IsNullOrWhiteSpace(lastElement.SyncKey))
            {
                string kind = !string.IsNullOrWhiteSpace(lastElement.Kind)
                    ? lastElement.Kind
                    : (kindBySyncKey.TryGetValue(lastElement.SyncKey, out var k) ? k : string.Empty);
                AddOrUpdateFailedElement(result, new ApplyFailedElement
                {
                    SyncKey = lastElement.SyncKey,
                    Kind = kind,
                    Code = "REVIT_TRANSACTION_ROLLED_BACK",
                    Message = "Revit transaction rolled back while processing this element."
                });
            }

            return result;
        }

        public static BimmuxException BuildAtomicRollbackException(
            IReadOnlyList<ApplyFailedElement> failedElements,
            int totalElements,
            int wouldHaveSucceeded)
        {
            var list = failedElements != null
                ? failedElements.Where(f => f != null).ToList()
                : new List<ApplyFailedElement>();
            var keyPreview = list
                .Select(f => f.SyncKey)
                .Where(k => !string.IsNullOrEmpty(k))
                .Distinct(StringComparer.Ordinal)
                .ToList();

            string keysSuffix = string.Empty;
            if (keyPreview.Count > 0)
            {
                var shown = keyPreview.Take(8).ToList();
                string extra = keyPreview.Count > 8 ? $", +{keyPreview.Count - 8} more" : string.Empty;
                keysSuffix = $" ({string.Join(", ", shown)}{extra})";
            }

            string message = $"Apply rolled back atomically: {list.Count} element(s) failed{keysSuffix}.";
            string hint = $"No changes were committed in this transaction. Fix the failed elements and retry, or {char.ToLowerInvariant(KeepGoingHint[0])}{KeepGoingHint.Substring(1)}";

            var ctx = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["atomic_rollback"] = true,
                ["rolled_back"] = true,
                ["failed_count"] = list.Count,
                ["failed_elements"] = BuildFailedElementsPayload(list),
                ["summary"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["created"] = 0,
                    ["updated"] = 0,
                    ["adopted"] = 0,
                    ["recreated"] = 0,
                    ["deleted"] = 0,
                    ["skipped"] = 0,
                    ["noop"] = 0,
                    ["failed"] = list.Count,
                    ["would_have_succeeded"] = Math.Max(0, wouldHaveSucceeded),
                    ["total"] = Math.Max(0, totalElements)
                }
            };

            string primaryKey = keyPreview.Count > 0 ? keyPreview[0] : null;
            return new BimmuxException(
                AtomicRollbackErrorCode,
                message,
                hint: hint,
                retryable: false,
                syncKey: primaryKey,
                context: ctx);
        }

        public static BimmuxException EnrichRollbackExceptionWithFailedElements(
            BimmuxException rollbackEx,
            IReadOnlyList<Dictionary<string, object>> elements,
            IReadOnlyList<ApplyFailedElement> priorFailedElements = null,
            LastElementContext lastElement = null)
        {
            if (rollbackEx == null)
                return null;

            var ctx = rollbackEx.Context != null
                ? new Dictionary<string, object>(rollbackEx.Context, StringComparer.Ordinal)
                : new Dictionary<string, object>(StringComparer.Ordinal);

            var failedElements = ExtractFailedElementsFromRollbackContext(
                ctx,
                elements,
                priorFailedElements,
                lastElement);

            ctx["atomic_rollback"] = true;
            ctx["failed_count"] = failedElements.Count;
            ctx["failed_elements"] = BuildFailedElementsPayload(failedElements);

            string hint = rollbackEx.Hint ?? string.Empty;
            if (hint.IndexOf("--keep-going", StringComparison.OrdinalIgnoreCase) < 0)
            {
                hint = string.IsNullOrWhiteSpace(hint)
                    ? KeepGoingHint
                    : hint.TrimEnd() + " " + KeepGoingHint;
            }

            string primarySyncKey = !string.IsNullOrWhiteSpace(rollbackEx.SyncKey)
                ? rollbackEx.SyncKey
                : (failedElements.Count > 0 ? failedElements[0].SyncKey : null);

            return new BimmuxException(
                rollbackEx.ErrorCode,
                rollbackEx.Message,
                hint: hint,
                retryable: rollbackEx.Retryable,
                syncKey: primarySyncKey,
                field: rollbackEx.Field,
                context: ctx,
                inner: rollbackEx);
        }

        public static KeepGoingReplayPlan BuildKeepGoingReplayPlan(
            IReadOnlyList<Dictionary<string, object>> elements,
            int batchStartIndex,
            int batchProcessedEnd,
            ISet<string> previouslySkippedSyncKeys,
            IReadOnlyList<ApplyFailedElement> priorFailedElements,
            BisectReport bisectReport,
            Dictionary<string, object> rollbackContext)
        {
            var plan = new KeepGoingReplayPlan();
            if (elements == null || elements.Count == 0)
                return plan;

            int clampedStart = Math.Max(0, batchStartIndex);
            int clampedEnd = Math.Min(elements.Count, batchProcessedEnd);
            if (clampedEnd <= clampedStart)
                return plan;

            var batchKeys = new HashSet<string>(StringComparer.Ordinal);
            var levelNameBySyncKey = new Dictionary<string, string>(StringComparer.Ordinal);
            var kindBySyncKey = new Dictionary<string, string>(StringComparer.Ordinal);

            for (int i = clampedStart; i < clampedEnd; i++)
            {
                var el = elements[i];
                if (el == null)
                    continue;
                string sk = JsonCodec.GetString(el, "sync_key", string.Empty);
                string kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).ToLowerInvariant();
                if (!string.IsNullOrEmpty(sk))
                {
                    batchKeys.Add(sk);
                    kindBySyncKey[sk] = kind;
                    if (string.Equals(kind, "level", StringComparison.OrdinalIgnoreCase))
                    {
                        string lvlName = JsonCodec.GetString(el, "name", string.Empty);
                        if (!string.IsNullOrWhiteSpace(lvlName))
                            levelNameBySyncKey[sk] = lvlName.Trim();
                    }
                }
            }

            if (previouslySkippedSyncKeys != null)
            {
                foreach (var k in previouslySkippedSyncKeys)
                {
                    if (!string.IsNullOrEmpty(k))
                        plan.AllSkipSyncKeys.Add(k);
                }
            }

            void RecordFailed(ApplyFailedElement item)
            {
                if (item == null || string.IsNullOrWhiteSpace(item.SyncKey))
                    return;
                AddOrUpdateFailedElement(plan.AllFailedElements, item);
                plan.AllSkipSyncKeys.Add(item.SyncKey);
                if (levelNameBySyncKey.TryGetValue(item.SyncKey, out var lvlName))
                    plan.AllFailedLevelNames.Add(lvlName);
            }

            if (priorFailedElements != null)
            {
                foreach (var pf in priorFailedElements)
                    RecordFailed(pf);
            }

            bool newCulprits = false;
            int priorSkipCount = plan.AllSkipSyncKeys.Count;

            if (bisectReport != null && bisectReport.Culprits.Count > 0)
            {
                foreach (var culprit in bisectReport.Culprits)
                {
                    if (culprit == null || string.IsNullOrWhiteSpace(culprit.SyncKey))
                        continue;
                    string kind = !string.IsNullOrWhiteSpace(culprit.Kind)
                        ? culprit.Kind
                        : (kindBySyncKey.TryGetValue(culprit.SyncKey, out var mk) ? mk : string.Empty);
                    string msg = !string.IsNullOrWhiteSpace(culprit.ErrorMessage)
                        ? culprit.ErrorMessage
                        : ExtractFirstFailureMessage(culprit.Failures);
                    if (string.IsNullOrWhiteSpace(msg))
                        msg = "Revit transaction rolled back on commit.";

                    if (!plan.AllSkipSyncKeys.Contains(culprit.SyncKey))
                        newCulprits = true;

                    RecordFailed(new ApplyFailedElement
                    {
                        SyncKey = culprit.SyncKey,
                        Kind = kind,
                        Code = "REVIT_TRANSACTION_ROLLED_BACK",
                        Message = msg
                    });
                }
            }
            else if (rollbackContext != null)
            {
                // Fallback: use any batch sync_keys reported directly in Revit failures
                var fromCtx = ExtractFailedElementsFromRollbackContext(rollbackContext, elements);
                foreach (var f in fromCtx)
                {
                    if (string.IsNullOrWhiteSpace(f.SyncKey) || !batchKeys.Contains(f.SyncKey))
                        continue;
                    if (!plan.AllSkipSyncKeys.Contains(f.SyncKey))
                        newCulprits = true;
                    RecordFailed(f);
                }
            }

            // Propagate HOST_FAILED to direct & transitive dependents in [clampedStart, clampedEnd)
            // Repeat until fixed point in case elements aren't strictly topologically ordered.
            bool changed;
            do
            {
                changed = false;
                for (int i = clampedStart; i < clampedEnd; i++)
                {
                    var el = elements[i];
                    if (el == null)
                        continue;
                    string sk = JsonCodec.GetString(el, "sync_key", string.Empty);
                    if (string.IsNullOrEmpty(sk) || plan.AllSkipSyncKeys.Contains(sk))
                        continue;

                    if (TryFindFailedDependency(el, plan.AllSkipSyncKeys, plan.AllFailedLevelNames, out var failedHostKey))
                    {
                        string kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).ToLowerInvariant();
                        RecordFailed(BuildHostFailedElement(sk, kind, failedHostKey));
                        changed = true;
                    }
                }
            } while (changed);

            if (plan.AllSkipSyncKeys.Count > priorSkipCount)
                newCulprits = true;

            plan.NewCulpritsFound = newCulprits;

            for (int i = clampedStart; i < clampedEnd; i++)
            {
                var el = elements[i];
                string sk = JsonCodec.GetString(el, "sync_key", string.Empty);
                if (string.IsNullOrEmpty(sk) || !plan.AllSkipSyncKeys.Contains(sk))
                    plan.CleanElementIndices.Add(i);
            }

            return plan;
        }

        private static Dictionary<string, string> BuildKindBySyncKeyMap(
            IReadOnlyList<Dictionary<string, object>> elements)
        {
            var map = new Dictionary<string, string>(StringComparer.Ordinal);
            if (elements == null)
                return map;
            foreach (var el in elements)
            {
                if (el == null)
                    continue;
                string sk = JsonCodec.GetString(el, "sync_key", string.Empty);
                string kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).ToLowerInvariant();
                if (!string.IsNullOrEmpty(sk) && !map.ContainsKey(sk))
                    map[sk] = kind;
            }
            return map;
        }

        private static List<string> ExtractSyncKeysFromFailureDict(Dictionary<string, object> f)
        {
            var keys = new List<string>();
            if (f == null)
                return keys;

            if (f.TryGetValue("sync_keys", out var sksObj) && sksObj is System.Collections.IEnumerable sksEnum)
            {
                foreach (var raw in sksEnum)
                {
                    string sk = Convert.ToString(raw);
                    if (!string.IsNullOrWhiteSpace(sk) && !keys.Contains(sk, StringComparer.Ordinal))
                        keys.Add(sk);
                }
            }
            if (keys.Count == 0)
            {
                string single = JsonCodec.GetString(f, "sync_key", string.Empty);
                if (!string.IsNullOrWhiteSpace(single))
                    keys.Add(single);
            }
            return keys;
        }

        private static string ExtractFirstFailureMessage(Dictionary<string, object> holder)
        {
            if (holder != null &&
                holder.TryGetValue("failures", out var fObj) &&
                fObj is IReadOnlyList<Dictionary<string, object>> fTyped)
            {
                return ExtractFirstFailureMessage(fTyped);
            }
            if (holder != null &&
                holder.TryGetValue("failures", out var fRaw) &&
                fRaw is System.Collections.IEnumerable fEnum)
            {
                foreach (var item in fEnum)
                {
                    if (item is Dictionary<string, object> d)
                    {
                        string msg = JsonCodec.GetString(d, "message", string.Empty);
                        if (!string.IsNullOrWhiteSpace(msg))
                            return msg;
                    }
                }
            }
            return string.Empty;
        }

        private static string ExtractFirstFailureMessage(IReadOnlyList<Dictionary<string, object>> failures)
        {
            if (failures == null)
                return string.Empty;
            foreach (var f in failures)
            {
                if (f == null) continue;
                string msg = JsonCodec.GetString(f, "message", string.Empty);
                if (!string.IsNullOrWhiteSpace(msg))
                    return msg;
            }
            return string.Empty;
        }
    }
}
