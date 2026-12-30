using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless pure-managed tests for ARC-233 (Issue #100):
    /// - FailureRecord capture (Warning, Error, DocumentCorruption, failing + additional IDs, resolution_caption)
    /// - Deduplication across IFailuresPreprocessor and Application.FailuresProcessing fallback
    /// - Pre-rollback ElementId -> sync_key resolution surviving post-rollback element invalidation
    /// - BuildRollbackErrorContext / BuildRollbackException with failures and last_element fallback
    /// - RevitExecutor.EnrichErrorOutcomeWithAppFailures backfill
    /// - RollbackBisector O(log N) binary search for single, multiple, and pair-interaction culprits
    /// Zero RevitAPI.dll runtime dependency.
    /// </summary>
    public class TransactionRollbackTests
    {
        [Fact]
        public void FailureCollector_CapturesWarningErrorAndDocumentCorruption_WithAdditionalIdsAndResolutionCaption()
        {
            var idMap = new Dictionary<long, string>
            {
                [1001L] = "wall/W01",
                [1002L] = "wall/W02",
                [1003L] = "floor/F01"
            };
            var collector = new FailureCollector(id => idMap.TryGetValue(id, out var sk) ? sk : null);

            collector.Record(
                source: "revit_failure_preprocessor",
                severity: "warning",
                failureId: "11111111-0000-0000-0000-000000000001",
                message: "Highlighted walls overlap.",
                failingElementIds: new[] { 1001L },
                additionalElementIds: new[] { 1002L, 1001L }, // duplicate 1001 must be deduped
                resolutionCaption: "Unjoin Elements",
                action: "deleted_warning");

            collector.Record(
                source: "revit_failure_preprocessor",
                severity: "error",
                failureId: "22222222-0000-0000-0000-000000000002",
                message: "Can't keep elements joined.",
                failingElementIds: new[] { 1001L },
                additionalElementIds: new[] { 1002L },
                resolutionCaption: "Unjoin Elements",
                action: "rollback_required");

            collector.Record(
                source: "revit_failure_preprocessor",
                severity: "documentcorruption",
                failureId: "33333333-0000-0000-0000-000000000003",
                message: "Corrupted slab boundary detected.",
                failingElementIds: new[] { 1003L },
                resolutionCaption: string.Empty,
                action: "rollback_required_corruption");

            Assert.Equal(3, collector.Count);
            Assert.Single(collector.GetWarningRecords());
            Assert.Equal(2, collector.GetErrorRecords().Count);

            var rollbackDicts = collector.GetRollbackFailureDicts();
            Assert.Equal(2, rollbackDicts.Count);

            var errDict = rollbackDicts[0];
            Assert.Equal("error", errDict["severity"]);
            Assert.Equal("22222222-0000-0000-0000-000000000002", errDict["failure_id"]);
            Assert.Equal("Can't keep elements joined.", errDict["message"]);
            Assert.Equal("Unjoin Elements", errDict["resolution_caption"]);
            Assert.Equal(new List<long> { 1001L, 1002L }, Assert.IsType<List<long>>(errDict["element_ids"]));
            Assert.Equal(new List<string> { "wall/W01", "wall/W02" }, Assert.IsType<List<string>>(errDict["sync_keys"]));
            Assert.Equal("wall/W01", errDict["sync_key"]);

            var corrDict = rollbackDicts[1];
            Assert.Equal("documentcorruption", corrDict["severity"]);
            Assert.Equal("floor/F01", corrDict["sync_key"]);
        }

        [Fact]
        public void FailureCollector_DeduplicatesAcrossPreprocessorAndFailuresProcessingFallback()
        {
            var collector = new FailureCollector(id => id == 501L ? "wall/W05" : null);

            // 1. Observed first by FailuresProcessing (missing resolution caption and extra key)
            bool added1 = collector.Record(
                source: "revit_failures_processing",
                severity: "error",
                failureId: "AAAA1111-2222-3333-4444-555566667777",
                message: "Line is slightly off axis.",
                failingElementIds: new[] { 502L, 501L },
                resolutionCaption: string.Empty,
                action: "observed_in_failures_processing");

            // 2. Same failure observed by IFailuresPreprocessor with reordered element IDs, resolution caption, and extra pre-resolved key
            bool added2 = collector.Record(
                source: "revit_failure_preprocessor",
                severity: "error",
                failureId: "aaaa1111-2222-3333-4444-555566667777",
                message: "Line is slightly off axis.",
                failingElementIds: new[] { 501L },
                additionalElementIds: new[] { 502L },
                resolutionCaption: "Delete Element(s)",
                action: "rollback_required",
                preResolvedSyncKeys: new[] { "wall/W06" });

            // 3. Distinct failure captured ONLY via FailuresProcessing fallback (bypassing IFailuresPreprocessor)
            bool added3 = collector.Record(
                source: "revit_failures_processing",
                severity: "error",
                failureId: "BBBB1111-2222-3333-4444-555566667777",
                message: "Updater rejected modification.",
                failingElementIds: new[] { 501L },
                action: "observed_in_failures_processing");

            Assert.True(added1);
            Assert.False(added2);
            Assert.True(added3);
            Assert.Equal(2, collector.Count);

            var dicts = collector.GetRollbackFailureDicts();
            Assert.Equal(2, dicts.Count);
            Assert.Equal("Delete Element(s)", dicts[0]["resolution_caption"]);
            Assert.Equal("rollback_required", dicts[0]["action"]);
            var keys0 = Assert.IsType<List<string>>(dicts[0]["sync_keys"]);
            Assert.Contains("wall/W05", keys0);
            Assert.Contains("wall/W06", keys0);

            Assert.Equal("Updater rejected modification.", dicts[1]["message"]);
            Assert.Equal("revit_failures_processing", dicts[1]["source"]);
            Assert.Equal("wall/W05", dicts[1]["sync_key"]);
        }

        [Fact]
        public void FailureCollector_ResolvesSyncKeysPreRollback_SurvivingPostRollbackDeletedElements()
        {
            // Simulate an in-flight ElementId -> sync_key map active BEFORE rollback.
            var inFlightCreatedMap = new Dictionary<long, string>
            {
                [88001L] = "wall/W_New_01",
                [88002L] = "door/D_New_02"
            };
            bool documentRolledBack = false;

            string LiveResolver(long id)
            {
                // After rollback, newly created elements no longer exist in doc (doc.GetElement returns null).
                if (documentRolledBack)
                    return null;
                return inFlightCreatedMap.TryGetValue(id, out var sk) ? sk : null;
            }

            var collector = new FailureCollector(LiveResolver);
            collector.Record(
                source: "revit_failure_preprocessor",
                severity: "error",
                failureId: "99999999-1111-2222-3333-444444444444",
                message: "Can't make type 'Door 900x2100' inside host wall.",
                failingElementIds: new[] { 88002L },
                additionalElementIds: new[] { 88001L },
                resolutionCaption: "Delete Instance",
                action: "rollback_required");

            // Now simulate Revit rolling back the transaction (doc.GetElement returns null for 88001/88002).
            documentRolledBack = true;
            inFlightCreatedMap.Clear();

            var rollbackFailures = collector.GetRollbackFailureDicts(LiveResolver);
            var ctx = BatchTransactionContext.BuildRollbackErrorContext(
                "RolledBack",
                rollbackFailures,
                resolveSyncKeyByElementId: LiveResolver);

            var failures = Assert.IsType<List<Dictionary<string, object>>>(ctx["failures"]);
            Assert.Single(failures);
            var syncKeys = Assert.IsType<List<string>>(failures[0]["sync_keys"]);
            Assert.Equal(new List<string> { "door/D_New_02", "wall/W_New_01" }, syncKeys);
            Assert.Equal("door/D_New_02", failures[0]["sync_key"]);
        }

        [Fact]
        public void FailureCollector_FallsBackToWarningsOnRollback_WhenNoErrorSeverityWasRecorded()
        {
            var collector = new FailureCollector(id => id == 777L ? "room/R01" : null);
            collector.Record(
                source: "revit_failure_preprocessor",
                severity: "warning",
                failureId: "77777777-0000-0000-0000-000000000001",
                message: "Room is not in a properly enclosed region.",
                failingElementIds: new[] { 777L },
                action: "deleted_warning");

            var rollbackDicts = collector.GetRollbackFailureDicts();
            Assert.Single(rollbackDicts);
            Assert.Equal("warning", rollbackDicts[0]["severity"]);
            Assert.Equal("room/R01", rollbackDicts[0]["sync_key"]);
        }

        [Fact]
        public void BuildRollbackErrorContext_IncludesFailuresAndLastElementFallback_WhenFailuresEmpty()
        {
            var lastElem = new LastElementContext
            {
                SyncKey = "wall/W14",
                Kind = "wall",
                Index = 13,
                Total = 22
            };

            // Case 1: Revit emitted zero failures on rollback -> last_element MUST still be populated!
            var emptyCtx = BatchTransactionContext.BuildRollbackErrorContext(
                "RolledBack",
                new List<Dictionary<string, object>>(),
                resolveSyncKeyByElementId: null,
                lastElement: lastElem);

            Assert.Equal("RolledBack", emptyCtx["transaction_status"]);
            var emptyFailures = Assert.IsType<List<Dictionary<string, object>>>(emptyCtx["failures"]);
            Assert.Empty(emptyFailures);

            var leDict = Assert.IsType<Dictionary<string, object>>(emptyCtx["last_element"]);
            Assert.Equal("wall/W14", leDict["sync_key"]);
            Assert.Equal("wall", leDict["kind"]);
            Assert.Equal(13, leDict["index"]);
            Assert.Equal(22, leDict["total"]);

            var ex = BatchTransactionContext.BuildRollbackException(
                "RolledBack",
                new List<Dictionary<string, object>>(),
                resolveSyncKeyByElementId: null,
                lastElement: lastElem);

            Assert.Equal("REVIT_TRANSACTION_ROLLED_BACK", ex.ErrorCode);
            Assert.Equal("wall/W14", ex.SyncKey);
            Assert.Contains("wall/W14", ex.Message);
            Assert.Contains("14/22", ex.Message);
            Assert.Contains("bisect_on_rollback", ex.Hint);

            // Case 2: Both failures AND last_element AND bisect culprits present
            var captured = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["severity"] = "error",
                    ["failure_id"] = "12121212-3434-5656-7878-909090909090",
                    ["message"] = "Wall profile is self-intersecting.",
                    ["element_ids"] = new List<long> { 3001L },
                    ["sync_keys"] = new List<string> { "wall/W14" },
                    ["sync_key"] = "wall/W14"
                }
            };
            var fullCtx = BatchTransactionContext.BuildRollbackErrorContext(
                "RolledBack",
                captured,
                lastElement: lastElem,
                culpritSyncKeys: new[] { "wall/W14" },
                bisectProbes: 10);

            Assert.Single(Assert.IsType<List<Dictionary<string, object>>>(fullCtx["failures"]));
            Assert.True(fullCtx.ContainsKey("last_element"));
            Assert.Equal(new List<string> { "wall/W14" }, Assert.IsType<List<string>>(fullCtx["culprit_sync_keys"]));
            Assert.Equal(10, fullCtx["bisect_probes"]);
        }

        [Fact]
        public void RevitExecutor_EnrichErrorOutcomeWithAppFailures_BackfillsEmptyRollbackFailures()
        {
            var emptyRollbackEx = BatchTransactionContext.BuildRollbackException(
                "RolledBack",
                new List<Dictionary<string, object>>());
            var appCollector = new FailureCollector();
            appCollector.Record(
                source: "revit_failures_processing",
                severity: "error",
                failureId: "44444444-5555-6666-7777-888888888888",
                message: "Cannot assimilate group due to constraint violation.",
                failingElementIds: new[] { 9101L },
                action: "observed_in_failures_processing");

            var outcome = ExecutionOutcome.EnrichErrorOutcomeWithAppFailures(
                emptyRollbackEx,
                appCollector,
                new List<Dictionary<string, object>>());

            Assert.False(outcome.Ok);
            Assert.Equal("REVIT_TRANSACTION_ROLLED_BACK", outcome.ErrorCode);
            Assert.Contains("Cannot assimilate group due to constraint violation.", outcome.ErrorMessage);
            var failures = Assert.IsType<List<Dictionary<string, object>>>(outcome.ErrorContext["failures"]);
            Assert.Single(failures);
            Assert.Equal("44444444-5555-6666-7777-888888888888", failures[0]["failure_id"]);
        }

        [Fact]
        public void RollbackBisector_PinpointsSingleCulpritOutOf22Elements_InOLogNProbes()
        {
            var candidates = Enumerable.Range(0, 22)
                .Select(i => new BisectCandidate
                {
                    SyncKey = $"wall/W{i + 1:D2}",
                    Kind = "wall",
                    Index = i
                })
                .ToList();

            const string culpritKey = "wall/W14";
            var report = RollbackBisector.FindCulprits(
                candidates,
                subset =>
                {
                    if (subset.Any(c => c.SyncKey == culpritKey))
                    {
                        return BisectProbeResult.Fail(
                            "Revit transaction RolledBack: Invalid wall sketch [wall/W14]",
                            new List<Dictionary<string, object>>
                            {
                                new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["severity"] = "error",
                                    ["message"] = "Invalid wall sketch",
                                    ["sync_keys"] = new List<string> { culpritKey }
                                }
                            });
                    }
                    return BisectProbeResult.Pass();
                },
                knownBatchFailure: BisectProbeResult.Fail("Batch rolled back"));

            Assert.Equal(new List<string> { culpritKey }, report.CulpritSyncKeys);
            Assert.Single(report.Culprits);
            Assert.Equal(13, report.Culprits[0].Index);
            Assert.Contains("Invalid wall sketch", report.Culprits[0].ErrorMessage);
            Assert.Single(report.Culprits[0].Failures);
            Assert.False(report.InteractionOnly);
            // O(log2(22)) binary search: at most 2 * ceil(log2(22)) = 10 probes (vs 22 linear)
            Assert.InRange(report.ProbeCount, 1, 10);
        }

        [Fact]
        public void RollbackBisector_PinpointsTwoCulpritsOutOf16Elements_InOLogNProbes()
        {
            var candidates = Enumerable.Range(0, 16)
                .Select(i => new BisectCandidate
                {
                    SyncKey = $"wall/W{i + 1:D2}",
                    Kind = "wall",
                    Index = i
                })
                .ToList();

            var culpritMessages = new Dictionary<string, string>(StringComparer.Ordinal)
            {
                ["wall/W04"] = "Wall W04 zero height",
                ["wall/W12"] = "Wall W12 self-intersecting profile"
            };

            var report = RollbackBisector.FindCulprits(
                candidates,
                subset =>
                {
                    var hits = subset.Where(c => culpritMessages.ContainsKey(c.SyncKey)).ToList();
                    if (hits.Count == 0)
                        return BisectProbeResult.Pass();
                    string msg = string.Join(" | ", hits.Select(h => culpritMessages[h.SyncKey]));
                    var failures = hits.Select(h => new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["severity"] = "error",
                        ["message"] = culpritMessages[h.SyncKey],
                        ["sync_keys"] = new List<string> { h.SyncKey }
                    }).ToList();
                    return BisectProbeResult.Fail(msg, failures);
                },
                knownBatchFailure: BisectProbeResult.Fail("Batch rolled back"));

            Assert.Equal(new List<string> { "wall/W04", "wall/W12" }, report.CulpritSyncKeys);
            Assert.Equal(2, report.Culprits.Count);
            Assert.Equal("Wall W04 zero height", report.Culprits[0].ErrorMessage);
            Assert.Equal("Wall W12 self-intersecting profile", report.Culprits[1].ErrorMessage);
            Assert.False(report.InteractionOnly);
            // 2 culprits in 16 elements: 2 + 6 + 6 = 14 probes (< 16 linear, O(k log N))
            Assert.InRange(report.ProbeCount, 1, 14);
        }

        [Fact]
        public void RollbackBisector_PinpointsCrossHalfInteractionPair_InOLogNProbes()
        {
            var candidates = Enumerable.Range(0, 16)
                .Select(i => new BisectCandidate
                {
                    SyncKey = $"wall/W{i + 1:D2}",
                    Kind = "wall",
                    Index = i
                })
                .ToList();

            // Neither wall/W03 nor wall/W12 fails alone; only the pair together triggers rollback.
            var report = RollbackBisector.FindCulprits(
                candidates,
                subset =>
                {
                    bool hasA = subset.Any(c => c.SyncKey == "wall/W03");
                    bool hasB = subset.Any(c => c.SyncKey == "wall/W12");
                    if (hasA && hasB)
                        return BisectProbeResult.Fail("Highlighted walls overlap completely.");
                    return BisectProbeResult.Pass();
                },
                knownBatchFailure: BisectProbeResult.Fail("Highlighted walls overlap completely."));

            Assert.True(report.InteractionOnly);
            Assert.Equal(new List<string> { "wall/W03", "wall/W12" }, report.CulpritSyncKeys);
            Assert.InRange(report.ProbeCount, 1, 14);
        }

        [Fact]
        public void RollbackBisector_ExpandWithDependencies_PullsTransitiveHostAndLevel()
        {
            var elements = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "level/L1", ["kind"] = "level", ["name"] = "Level 1" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "wall/W1", ["kind"] = "wall", ["level"] = "Level 1" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "wall/W2", ["kind"] = "wall", ["level"] = "Level 1" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "door/D1", ["kind"] = "family_instance", ["host_sync_key"] = "wall/W1", ["level"] = "Level 1" }
            };

            var expanded = RollbackBisector.ExpandWithDependencies(elements, new[] { 3 });
            Assert.Equal(new List<int> { 0, 1, 3 }, expanded);
        }

        [Fact]
        public void RollbackBisector_RespectsMaxProbesAndCancellation()
        {
            var candidates = Enumerable.Range(0, 16)
                .Select(i => new BisectCandidate { SyncKey = $"wall/W{i + 1:D2}", Kind = "wall", Index = i })
                .ToList();

            var capped = RollbackBisector.FindCulprits(
                candidates,
                _ => BisectProbeResult.Fail("every subset fails"),
                knownBatchFailure: BisectProbeResult.Fail("batch fails"),
                maxProbes: 4);

            Assert.Equal(4, capped.ProbeCount);
            Assert.True(capped.TruncatedByProbeLimit);

            var cancelled = RollbackBisector.FindCulprits(
                candidates,
                _ => BisectProbeResult.Fail("never called"),
                knownBatchFailure: BisectProbeResult.Fail("batch fails"),
                isCancelled: () => true);

            Assert.Equal(0, cancelled.ProbeCount);
            Assert.Empty(cancelled.Culprits);
        }

        [Fact]
        public void RollbackBisector_BrokenHostWallWithInnocentHostedDoor_ReportsOnlyHostWallInOLogNProbes()
        {
            var elements = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "level/L1", ["kind"] = "level", ["name"] = "Level 1" }
            };
            for (int i = 1; i <= 12; i++)
            {
                elements.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = $"wall/W{i:D2}",
                    ["kind"] = "wall",
                    ["level"] = "Level 1"
                });
            }
            elements.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "door/D01",
                ["kind"] = "family_instance",
                ["host_sync_key"] = "wall/W01",
                ["level"] = "Level 1"
            });

            var candidates = elements
                .Select((el, idx) => new BisectCandidate
                {
                    SyncKey = JsonCodec.GetString(el, "sync_key", string.Empty),
                    Kind = JsonCodec.GetString(el, "kind", string.Empty),
                    Index = idx
                })
                .ToList();
            var candByIdx = candidates.ToDictionary(c => c.Index);

            IReadOnlyList<BisectCandidate> Expand(IReadOnlyList<BisectCandidate> subset) =>
                RollbackBisector.ExpandWithDependencies(elements, subset.Select(c => c.Index).ToList())
                    .Where(idx => candByIdx.ContainsKey(idx))
                    .Select(idx => candByIdx[idx])
                    .ToList();

            // Simulate Revit dry-run probe where wall/W01 always causes rollback (and door/D01 expands to include wall/W01).
            var report = RollbackBisector.FindCulprits(
                candidates,
                subset =>
                {
                    var expanded = Expand(subset);
                    if (expanded.Any(c => c.SyncKey == "wall/W01"))
                        return BisectProbeResult.Fail("Wall W01 invalid profile [wall/W01]");
                    return BisectProbeResult.Pass();
                },
                knownBatchFailure: BisectProbeResult.Fail("Batch rolled back"),
                expandDependencies: Expand);

            Assert.Equal(new List<string> { "wall/W01" }, report.CulpritSyncKeys);
            Assert.DoesNotContain("door/D01", report.CulpritSyncKeys);
            Assert.False(report.InteractionOnly);
            Assert.False(report.TruncatedByProbeLimit);
            Assert.InRange(report.ProbeCount, 1, 10);
        }

        [Fact]
        public void RollbackBisector_BrokenSharedLevelReferencedByEntireBatch_ReportsOnlyLevelInOLogNProbes()
        {
            var elements = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "level/L1", ["kind"] = "level", ["name"] = "Level 1" }
            };
            for (int i = 1; i <= 21; i++)
            {
                elements.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = $"wall/W{i:D2}",
                    ["kind"] = "wall",
                    ["level"] = "Level 1"
                });
            }

            var candidates = elements
                .Select((el, idx) => new BisectCandidate
                {
                    SyncKey = JsonCodec.GetString(el, "sync_key", string.Empty),
                    Kind = JsonCodec.GetString(el, "kind", string.Empty),
                    Index = idx
                })
                .ToList();
            var candByIdx = candidates.ToDictionary(c => c.Index);

            IReadOnlyList<BisectCandidate> Expand(IReadOnlyList<BisectCandidate> subset) =>
                RollbackBisector.ExpandWithDependencies(elements, subset.Select(c => c.Index).ToList())
                    .Where(idx => candByIdx.ContainsKey(idx))
                    .Select(idx => candByIdx[idx])
                    .ToList();

            // Simulate a Copy/Monitored level/L1 breaking every probe whose expanded closure includes level/L1.
            var report = RollbackBisector.FindCulprits(
                candidates,
                subset =>
                {
                    var expanded = Expand(subset);
                    if (expanded.Any(c => c.SyncKey == "level/L1"))
                        return BisectProbeResult.Fail("Can't edit monitored level [level/L1]");
                    return BisectProbeResult.Pass();
                },
                knownBatchFailure: BisectProbeResult.Fail("Batch rolled back"),
                expandDependencies: Expand);

            Assert.Equal(new List<string> { "level/L1" }, report.CulpritSyncKeys);
            Assert.False(report.InteractionOnly);
            Assert.False(report.TruncatedByProbeLimit);
            // Must isolate level/L1 in O(log N) probes (~4-5), NOT burn the 64-probe budget!
            Assert.InRange(report.ProbeCount, 1, 8);
        }

        [Fact]
        public void RollbackBisector_UnsortedDependentBeforeBrokenHost_StillBlamesOnlyHost()
        {
            var elements = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "level/L1", ["kind"] = "level", ["name"] = "Level 1" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "wall/W01", ["kind"] = "wall", ["level"] = "Level 1" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "wall/W02", ["kind"] = "wall", ["level"] = "Level 1" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "door/D01", ["kind"] = "family_instance", ["host_sync_key"] = "wall/W01", ["level"] = "Level 1" }
            };

            // Intentionally put door/D01 FIRST before wall/W01.
            var candidates = new List<BisectCandidate>
            {
                new BisectCandidate { SyncKey = "door/D01", Kind = "family_instance", Index = 3 },
                new BisectCandidate { SyncKey = "wall/W02", Kind = "wall", Index = 2 },
                new BisectCandidate { SyncKey = "wall/W01", Kind = "wall", Index = 1 },
                new BisectCandidate { SyncKey = "level/L1", Kind = "level", Index = 0 }
            };
            var candByIdx = candidates.ToDictionary(c => c.Index);

            IReadOnlyList<BisectCandidate> Expand(IReadOnlyList<BisectCandidate> subset) =>
                RollbackBisector.ExpandWithDependencies(elements, subset.Select(c => c.Index).ToList())
                    .Where(idx => candByIdx.ContainsKey(idx))
                    .Select(idx => candByIdx[idx])
                    .ToList();

            var report = RollbackBisector.FindCulprits(
                candidates,
                subset =>
                {
                    var expanded = Expand(subset);
                    if (expanded.Any(c => c.SyncKey == "wall/W01"))
                        return BisectProbeResult.Fail("Wall W01 failed");
                    return BisectProbeResult.Pass();
                },
                knownBatchFailure: BisectProbeResult.Fail("Batch rolled back"),
                expandDependencies: Expand);

            Assert.Equal(new List<string> { "wall/W01" }, report.CulpritSyncKeys);
            Assert.DoesNotContain("door/D01", report.CulpritSyncKeys);
        }

        [Fact]
        public void RollbackBisector_SingleElementBatchWhoseProbePasses_ReportsZeroCulprits()
        {
            // Rollback originated outside element upsert (e.g. prune / drawings / ApplyProjectInfo).
            var candidates = new List<BisectCandidate>
            {
                new BisectCandidate { SyncKey = "wall/W01", Kind = "wall", Index = 0 }
            };

            var report = RollbackBisector.FindCulprits(
                candidates,
                _ => BisectProbeResult.Pass(),
                knownBatchFailure: BisectProbeResult.Fail("Rollback during prune/drawings"));

            Assert.Empty(report.Culprits);
            Assert.Empty(report.CulpritSyncKeys);
            Assert.False(report.InteractionOnly);
            Assert.Equal(1, report.ProbeCount);
        }

        [Fact]
        public void RollbackBisector_MultiElementBatchWhoseElementProbePasses_DoesNotReportInteractionOnly()
        {
            // Rollback originated outside element upsert (e.g. drawings / ConnectMepGraph / prune) and
            // does not reproduce on the element-only probe at all.
            var candidates = Enumerable.Range(0, 8)
                .Select(i => new BisectCandidate { SyncKey = $"wall/W{i + 1:D2}", Kind = "wall", Index = i })
                .ToList();

            var report = RollbackBisector.FindCulprits(
                candidates,
                _ => BisectProbeResult.Pass(),
                knownBatchFailure: BisectProbeResult.Fail("Rollback during drawings/prune"));

            Assert.Empty(report.Culprits);
            Assert.Empty(report.CulpritSyncKeys);
            Assert.False(report.InteractionOnly);
            // Left pass + right pass + combined confirmation pass = 3 probes
            Assert.Equal(3, report.ProbeCount);
        }

        [Fact]
        public void ExecutionOutcome_EnrichErrorOutcomeWithAppFailures_DoesNotLeakIntoBisectedOrNonRollbackErrors_AndPreservesBisectSummary()
        {
            var staleAppCollector = new FailureCollector();
            staleAppCollector.Record(
                source: "revit_failures_processing",
                severity: "error",
                failureId: "EEEE1111-0000-0000-0000-000000000001",
                message: "Stale ephemeral bisect probe failure.",
                failingElementIds: new[] { 999991L },
                action: "observed_in_failures_processing");

            // 1. Already-bisected rollback (even with empty failures) must NOT merge stale probe records
            //    and must preserve "; bisect culprits: [...]" in ErrorMessage.
            var lastElem = new LastElementContext { SyncKey = "wall/W14", Kind = "wall", Index = 13, Total = 22 };
            var bisectedEx = BatchTransactionContext.BuildRollbackException(
                "RolledBack",
                new List<Dictionary<string, object>>(),
                lastElement: lastElem,
                culpritSyncKeys: new[] { "wall/W14" },
                bisectProbes: 8);

            var bisectedOutcome = ExecutionOutcome.EnrichErrorOutcomeWithAppFailures(
                bisectedEx,
                staleAppCollector,
                new List<Dictionary<string, object>>());

            Assert.Contains("bisect culprits: [wall/W14]", bisectedOutcome.ErrorMessage);
            Assert.Contains("wall/W14", bisectedOutcome.ErrorMessage);
            var bisectedFailures = Assert.IsType<List<Dictionary<string, object>>>(bisectedOutcome.ErrorContext["failures"]);
            Assert.Empty(bisectedFailures);

            // 2. Rollback that already has populated failures must NOT be polluted with raw appCollector entries.
            var populatedEx = BatchTransactionContext.BuildRollbackException(
                "RolledBack",
                new List<Dictionary<string, object>>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["severity"] = "error",
                        ["failure_id"] = "AAAA0000-0000-0000-0000-000000000001",
                        ["message"] = "Real failure on wall/W02.",
                        ["element_ids"] = new List<long> { 2002L },
                        ["sync_keys"] = new List<string> { "wall/W02" }
                    }
                });

            var populatedOutcome = ExecutionOutcome.EnrichErrorOutcomeWithAppFailures(
                populatedEx,
                staleAppCollector,
                new List<Dictionary<string, object>>());

            var popFailures = Assert.IsType<List<Dictionary<string, object>>>(populatedOutcome.ErrorContext["failures"]);
            Assert.Single(popFailures);
            Assert.Equal("Real failure on wall/W02.", popFailures[0]["message"]);

            // 3. Non-rollback error must NEVER receive stale appFailureCollector records.
            var nonRollbackEx = new BimmuxException("SHORT_CURVE", "Curve too short.");
            var nonRollbackOutcome = ExecutionOutcome.EnrichErrorOutcomeWithAppFailures(
                nonRollbackEx,
                staleAppCollector,
                new List<Dictionary<string, object>>());

            Assert.Equal("SHORT_CURVE", nonRollbackOutcome.ErrorCode);
            Assert.Null(nonRollbackOutcome.ErrorContext);

            // 4. Thread-local FailureScopeIsolation suppresses yielding outer scopes while inner isolated scope is active.
            Assert.False(FailureScopeIsolation.IsIsolatedInnerScopeActive);
            Assert.False(FailureScopeIsolation.ShouldYieldToInnerScope(yieldToIsolatedInnerScopes: true));
            using (FailureScopeIsolation.EnterIsolatedScope())
            {
                Assert.True(FailureScopeIsolation.IsIsolatedInnerScopeActive);
                Assert.True(FailureScopeIsolation.ShouldYieldToInnerScope(yieldToIsolatedInnerScopes: true));
                Assert.False(FailureScopeIsolation.ShouldYieldToInnerScope(yieldToIsolatedInnerScopes: false));
            }
            Assert.False(FailureScopeIsolation.IsIsolatedInnerScopeActive);
            Assert.False(FailureScopeIsolation.ShouldYieldToInnerScope(yieldToIsolatedInnerScopes: true));
        }
    }
}
