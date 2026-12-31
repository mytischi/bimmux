using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.Linq;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Time budget and resume point of one <c>apply</c> call. A large model is applied in several calls: every call
    /// commits what it finished within the budget and returns a resume token that the client sends back (ARC-119).
    /// Without a budget the whole model is applied in one transaction group, as before.
    /// </summary>
    internal sealed class ApplyBatch
    {
        private readonly Stopwatch _elapsed = Stopwatch.StartNew();
        private readonly int _budgetMs;

        public int NextIndex { get; private set; }
        public bool MepMutated { get; set; }
        public bool ProjectInfoDone { get; set; }

        /// <summary>View colored by <c>apply --colors</c> since the first call, 0 when not chosen yet.</summary>
        public long ColorViewId { get; set; }

        /// <summary>True when this call continues an apply started by an earlier call.</summary>
        public bool Resumed { get; }

        /// <summary>Family definitions that need no more compiling (compiled, cached, in the model or failed).</summary>
        public int FamiliesPrepared { get; set; }

        /// <summary>Family definitions this call has finished with (loaded, already present or failed) and their total.</summary>
        public int FamiliesDone { get; set; }
        public int FamiliesTotal { get; set; }
        public HashSet<string> FailedFamilies { get; } = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        public HashSet<long> ProtectedElementIds { get; } = new HashSet<long>();
        public HashSet<string> PreservedAdoptedNativeKeys { get; } = new HashSet<string>(StringComparer.Ordinal);
        public HashSet<string> RecreatedSyncKeys { get; } = new HashSet<string>(StringComparer.Ordinal);
        public HashSet<string> FailedSyncKeys { get; } = new HashSet<string>(StringComparer.Ordinal);
        public HashSet<string> FailedLevelNames { get; } = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        /// <summary>
        /// Failing elements isolated by rollback-bisection in <c>--keep-going</c> mode that have not yet been
        /// visited when a replay stops at a time-budget boundary; carried through the resume token so later
        /// batches skip them directly without repeating rollback and bisection.
        /// </summary>
        public Dictionary<string, ApplyFailedElement> PendingSkippedFailures { get; } =
            new Dictionary<string, ApplyFailedElement>(StringComparer.Ordinal);

        /// <summary>Part of the work this call stopped at: "families", "definitions", "elements" or null when finished.</summary>
        public string StoppedAt { get; private set; }

        public bool Enabled => _budgetMs > 0;
        public bool Complete => StoppedAt == null;
        internal long ElapsedMilliseconds => _elapsed.ElapsedMilliseconds;

        private ApplyBatch(int budgetMs, bool resumed)
        {
            _budgetMs = Math.Max(0, budgetMs);
            Resumed = resumed;
        }

        public ApplyBatch(int budgetMs, Dictionary<string, object> resume)
        {
            _budgetMs = Math.Max(0, budgetMs);
            Resumed = resume?.Count > 0;
            NextIndex = Math.Max(0, JsonCodec.GetInt(resume, "next_index", 0));
            MepMutated = JsonCodec.GetBool(resume, "mep_mutated", false);
            ProjectInfoDone = JsonCodec.GetBool(resume, "project_info_done", false);
            if (resume != null && resume.TryGetValue("color_view_id", out var cvObj) &&
                long.TryParse(Convert.ToString(cvObj, CultureInfo.InvariantCulture), NumberStyles.Integer, CultureInfo.InvariantCulture, out long colorViewId))
            {
                ColorViewId = Math.Max(0, colorViewId);
            }
            if (resume != null && resume.TryGetValue("failed_families", out var ffObj) && ffObj is IList<object> ff)
            {
                foreach (var k in ff.Select(Convert.ToString).Where(k => !string.IsNullOrEmpty(k)))
                    FailedFamilies.Add(k);
            }
            if (resume != null && resume.TryGetValue("protected_element_ids", out var peObj) && peObj is IList<object> pe)
            {
                foreach (var item in pe)
                {
                    try
                    {
                        long id = Convert.ToInt64(item);
                        if (id > 0) ProtectedElementIds.Add(id);
                    }
                    catch { }
                }
            }
            if (resume != null && resume.TryGetValue("preserved_adopted_native_keys", out var panObj) && panObj is IList<object> pan)
            {
                foreach (var k in pan.Select(Convert.ToString).Where(k => !string.IsNullOrEmpty(k)))
                    PreservedAdoptedNativeKeys.Add(k);
            }
            if (resume != null && resume.TryGetValue("recreated_sync_keys", out var recObj) && recObj is IList<object> recKeys)
            {
                foreach (var k in recKeys.Select(Convert.ToString).Where(k => !string.IsNullOrEmpty(k)))
                    RecreatedSyncKeys.Add(k);
            }
            if (resume != null && resume.TryGetValue("failed_sync_keys", out var fsObj) && fsObj is IList<object> fsKeys)
            {
                foreach (var k in fsKeys.Select(Convert.ToString).Where(k => !string.IsNullOrEmpty(k)))
                    FailedSyncKeys.Add(k);
            }
            if (resume != null && resume.TryGetValue("failed_level_names", out var flObj) && flObj is IList<object> flNames)
            {
                foreach (var k in flNames.Select(Convert.ToString).Where(k => !string.IsNullOrEmpty(k)))
                    FailedLevelNames.Add(k);
            }
            if (resume != null && resume.TryGetValue("pending_skipped_failures", out var psfObj) && psfObj is IList<object> psfList)
            {
                foreach (var item in psfList)
                {
                    if (item is Dictionary<string, object> d)
                    {
                        string sk = JsonCodec.GetString(d, "sync_key", string.Empty);
                        if (!string.IsNullOrEmpty(sk))
                        {
                            PendingSkippedFailures[sk] = new ApplyFailedElement
                            {
                                SyncKey = sk,
                                Kind = JsonCodec.GetString(d, "kind", string.Empty),
                                Code = JsonCodec.GetString(d, "code", "REVIT_TRANSACTION_ROLLED_BACK"),
                                Message = JsonCodec.GetString(d, "message", string.Empty)
                            };
                        }
                    }
                }
            }
        }

        public void RecordFailedSyncKey(string syncKey, string failedLevelName = null)
        {
            if (!string.IsNullOrEmpty(syncKey))
            {
                FailedSyncKeys.Add(syncKey);
                PendingSkippedFailures.Remove(syncKey);
            }
            if (!string.IsNullOrWhiteSpace(failedLevelName))
                FailedLevelNames.Add(failedLevelName.Trim());
        }

        public ApplyBatch CreateReplaySnapshot()
        {
            var copy = new ApplyBatch(_budgetMs, Resumed)
            {
                NextIndex = NextIndex,
                MepMutated = MepMutated,
                ProjectInfoDone = ProjectInfoDone,
                ColorViewId = ColorViewId,
                FamiliesPrepared = FamiliesPrepared,
                FamiliesDone = FamiliesDone,
                FamiliesTotal = FamiliesTotal
            };
            copy.FailedFamilies.UnionWith(FailedFamilies);
            copy.ProtectedElementIds.UnionWith(ProtectedElementIds);
            copy.PreservedAdoptedNativeKeys.UnionWith(PreservedAdoptedNativeKeys);
            copy.RecreatedSyncKeys.UnionWith(RecreatedSyncKeys);
            copy.FailedSyncKeys.UnionWith(FailedSyncKeys);
            copy.FailedLevelNames.UnionWith(FailedLevelNames);
            foreach (var kv in PendingSkippedFailures)
            {
                copy.PendingSkippedFailures[kv.Key] = new ApplyFailedElement
                {
                    SyncKey = kv.Value.SyncKey,
                    Kind = kv.Value.Kind,
                    Code = kv.Value.Code,
                    Message = kv.Value.Message
                };
            }
            return copy;
        }

        /// <summary>
        /// Creates a fresh-budget replay copy right before re-running clean elements in <c>--keep-going</c>
        /// mode (so the time-budget stopwatch starts at 0 instead of inheriting time spent in the rolled-back
        /// attempt and bisection) and seeds <see cref="PendingSkippedFailures"/> so any unvisited culprit
        /// survives if replay hits a budget boundary.
        /// </summary>
        public ApplyBatch PrepareForReplay(IReadOnlyList<ApplyFailedElement> replayFailedElements)
        {
            var replay = CreateReplaySnapshot();
            if (replayFailedElements != null)
            {
                foreach (var fe in replayFailedElements)
                {
                    if (fe != null && !string.IsNullOrEmpty(fe.SyncKey))
                    {
                        replay.PendingSkippedFailures[fe.SyncKey] = new ApplyFailedElement
                        {
                            SyncKey = fe.SyncKey,
                            Kind = fe.Kind,
                            Code = fe.Code,
                            Message = fe.Message
                        };
                    }
                }
            }
            return replay;
        }

        /// <summary>
        /// Advances this snapshot across a rolled-back slice whose elements all failed (<c>CleanElementCount == 0</c>),
        /// preserving both <c>FailedSyncKeys</c> and <c>FailedLevelNames</c> in the resume token for later batches.
        /// </summary>
        public void ApplyAllFailedReplayPlan(KeepGoingReplayPlan replayPlan, int batchProcessedEnd, int totalElements)
        {
            AdvanceTo(batchProcessedEnd);
            if (batchProcessedEnd < totalElements)
                StopAt("elements");
            if (replayPlan != null)
            {
                foreach (var fe in replayPlan.AllFailedElements)
                {
                    if (fe != null && !string.IsNullOrEmpty(fe.SyncKey))
                        RecordFailedSyncKey(fe.SyncKey);
                }
                FailedLevelNames.UnionWith(replayPlan.AllFailedLevelNames);
            }
        }

        public void ProtectElementId(long elementId)
        {
            if (elementId > 0)
                ProtectedElementIds.Add(elementId);
        }

        public void PreserveAdoptedNativeKey(string syncKey)
        {
            if (!string.IsNullOrEmpty(syncKey))
                PreservedAdoptedNativeKeys.Add(syncKey);
        }

        public void RecordRecreatedSyncKey(string syncKey)
        {
            if (!string.IsNullOrEmpty(syncKey))
                RecreatedSyncKeys.Add(syncKey);
        }

        public static ApplyBatch FromParams(Dictionary<string, object> paramObj) =>
            new ApplyBatch(JsonCodec.GetInt(paramObj, "batch_budget_ms", 0), JsonCodec.GetObject(paramObj, "resume"));

        /// <summary>
        /// True when the budget is used up. At least one unit of work must be done first, so every call moves forward.
        /// </summary>
        public bool ShouldStop(int unitsDone) => IsBudgetSpent(_budgetMs, _elapsed.ElapsedMilliseconds, unitsDone);

        internal static bool IsBudgetSpent(int budgetMs, long elapsedMs, int unitsDone) =>
            budgetMs > 0 && unitsDone > 0 && elapsedMs >= budgetMs;

        public void StopAt(string part) => StoppedAt = part;

        public void AdvanceTo(int nextIndex) => NextIndex = nextIndex;

        public Dictionary<string, object> ToResult(int elementsTotal)
        {
            var map = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["complete"] = Complete,
                ["elements_done"] = Math.Min(NextIndex, elementsTotal),
                ["elements_total"] = elementsTotal,
                ["families_prepared"] = FamiliesPrepared,
                ["families_done"] = FamiliesDone,
                ["families_total"] = FamiliesTotal
            };
            if (!Complete)
            {
                map["stopped_at"] = StoppedAt;
                var resumeDict = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["next_index"] = NextIndex,
                    ["mep_mutated"] = MepMutated,
                    ["project_info_done"] = ProjectInfoDone,
                    ["color_view_id"] = ColorViewId,
                    ["failed_families"] = FailedFamilies.OrderBy(k => k, StringComparer.Ordinal).Cast<object>().ToList(),
                    ["protected_element_ids"] = ProtectedElementIds.OrderBy(id => id).Cast<object>().ToList(),
                    ["preserved_adopted_native_keys"] = PreservedAdoptedNativeKeys.OrderBy(k => k, StringComparer.Ordinal).Cast<object>().ToList(),
                    ["recreated_sync_keys"] = RecreatedSyncKeys.OrderBy(k => k, StringComparer.Ordinal).Cast<object>().ToList(),
                    ["failed_sync_keys"] = FailedSyncKeys.OrderBy(k => k, StringComparer.Ordinal).Cast<object>().ToList(),
                    ["failed_level_names"] = FailedLevelNames.OrderBy(k => k, StringComparer.OrdinalIgnoreCase).Cast<object>().ToList()
                };
                if (PendingSkippedFailures.Count > 0)
                {
                    resumeDict["pending_skipped_failures"] = PendingSkippedFailures.Values
                        .OrderBy(f => f.SyncKey, StringComparer.Ordinal)
                        .Select(f => (object)f.ToDictionary())
                        .ToList();
                }
                map["resume"] = resumeDict;
            }
            return map;
        }
    }
}
