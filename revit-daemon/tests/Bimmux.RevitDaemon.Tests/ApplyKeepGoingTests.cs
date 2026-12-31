using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless pure-managed tests for ARC-256 (Issue #142):
    /// - Default atomic rollback reporting ALL failed elements (sync_key, kind, code, message) + --keep-going hint
    /// - Commit-time rollback enrichment extracting failed_elements from bisect_culprits, failures, and last_element
    /// - Opt-in --keep-going dependency-aware HOST_FAILED propagation and RollbackBisector replay planning
    /// - Multi-batch ApplyBatch failed_sync_keys / failed_level_names resume & replay snapshot isolation
    /// Zero RevitAPI.dll runtime dependency.
    /// </summary>
    public class ApplyKeepGoingTests
    {
        private static Dictionary<string, object> MakeEl(
            string syncKey,
            string kind,
            string level = null,
            string hostSyncKey = null,
            string parentSyncKey = null,
            string name = null,
            IList<object> dependsOn = null)
        {
            var d = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = syncKey,
                ["kind"] = kind
            };
            if (!string.IsNullOrEmpty(level)) d["level"] = level;
            if (!string.IsNullOrEmpty(hostSyncKey)) d["host_sync_key"] = hostSyncKey;
            if (!string.IsNullOrEmpty(parentSyncKey)) d["parent_sync_key"] = parentSyncKey;
            if (!string.IsNullOrEmpty(name)) d["name"] = name;
            if (dependsOn != null) d["depends_on"] = dependsOn;
            return d;
        }

        [Fact]
        public void AtomicRollbackException_ReportsAllFailedSyncKeysKindsCodesAndKeepGoingHint()
        {
            var failed = new List<ApplyFailedElement>
            {
                new ApplyFailedElement
                {
                    SyncKey = "wall/bad-1",
                    Kind = "wall",
                    Code = "SHORT_CURVE",
                    Message = "Wall curve is shorter than Revit tolerance."
                },
                new ApplyFailedElement
                {
                    SyncKey = "railing/bad-2",
                    Kind = "railing",
                    Code = "REVIT_API_ERROR",
                    Message = "Railing path is self-intersecting."
                }
            };

            var ex = ApplyKeepGoingHelper.BuildAtomicRollbackException(
                failed,
                totalElements: 20,
                wouldHaveSucceeded: 18);

            Assert.Equal(ApplyKeepGoingHelper.AtomicRollbackErrorCode, ex.ErrorCode);
            Assert.Equal("wall/bad-1", ex.SyncKey);
            Assert.Contains("2 element(s) failed", ex.Message);
            Assert.Contains("wall/bad-1", ex.Message);
            Assert.Contains("railing/bad-2", ex.Message);
            Assert.Contains("--keep-going", ex.Hint);

            Assert.Equal(true, ex.Context["atomic_rollback"]);
            Assert.Equal(true, ex.Context["rolled_back"]);
            Assert.Equal(2, ex.Context["failed_count"]);

            var list = Assert.IsType<List<object>>(ex.Context["failed_elements"]);
            Assert.Equal(2, list.Count);
            var first = Assert.IsType<Dictionary<string, object>>(list[0]);
            Assert.Equal("wall/bad-1", first["sync_key"]);
            Assert.Equal("wall", first["kind"]);
            Assert.Equal("SHORT_CURVE", first["code"]);
            Assert.Equal("Wall curve is shorter than Revit tolerance.", first["message"]);

            var second = Assert.IsType<Dictionary<string, object>>(list[1]);
            Assert.Equal("railing/bad-2", second["sync_key"]);
            Assert.Equal("railing", second["kind"]);
            Assert.Equal("REVIT_API_ERROR", second["code"]);

            var summary = Assert.IsType<Dictionary<string, object>>(ex.Context["summary"]);
            Assert.Equal(0, summary["created"]);
            Assert.Equal(0, summary["updated"]);
            Assert.Equal(2, summary["failed"]);
            Assert.Equal(18, summary["would_have_succeeded"]);
            Assert.Equal(20, summary["total"]);
        }

        [Fact]
        public void EnrichRollbackException_ExtractsAllFailedElementsFromPriorFailuresAndBisectCulprits()
        {
            var elements = new List<Dictionary<string, object>>
            {
                MakeEl("level/L1", "level", name: "Level 1"),
                MakeEl("wall/bad-1", "wall", level: "Level 1"),
                MakeEl("railing/bad-2", "railing", level: "Level 1"),
                MakeEl("roof/bad-3", "roof", level: "Level 1")
            };

            var priorFailures = new List<ApplyFailedElement>
            {
                new ApplyFailedElement
                {
                    SyncKey = "wall/bad-1",
                    Kind = "wall",
                    Code = "SHORT_CURVE",
                    Message = "Wall curve too short."
                }
            };

            var bisectCulprits = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "railing/bad-2",
                    ["kind"] = "railing",
                    ["index"] = 2,
                    ["error_message"] = "Cannot generate top rail."
                }
            };

            var revitFailures = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["severity"] = "error",
                    ["message"] = "Roof footprint lines cannot intersect.",
                    ["sync_keys"] = new List<string> { "roof/bad-3" }
                }
            };

            var rollbackEx = BatchTransactionContext.BuildRollbackException(
                "RolledBack",
                revitFailures,
                culpritSyncKeys: new[] { "railing/bad-2" },
                bisectCulprits: bisectCulprits,
                bisectProbes: 6);

            var enriched = ApplyKeepGoingHelper.EnrichRollbackExceptionWithFailedElements(
                rollbackEx,
                elements,
                priorFailedElements: priorFailures);

            Assert.Equal("REVIT_TRANSACTION_ROLLED_BACK", enriched.ErrorCode);
            Assert.Contains("--keep-going", enriched.Hint);
            Assert.Equal(true, enriched.Context["atomic_rollback"]);
            Assert.Equal(3, enriched.Context["failed_count"]);

            var failedList = Assert.IsType<List<object>>(enriched.Context["failed_elements"]);
            Assert.Equal(3, failedList.Count);

            var byKey = failedList
                .Cast<Dictionary<string, object>>()
                .ToDictionary(d => Convert.ToString(d["sync_key"]), StringComparer.Ordinal);

            Assert.Equal("SHORT_CURVE", byKey["wall/bad-1"]["code"]);
            Assert.Equal("wall", byKey["wall/bad-1"]["kind"]);

            Assert.Equal("REVIT_TRANSACTION_ROLLED_BACK", byKey["railing/bad-2"]["code"]);
            Assert.Equal("railing", byKey["railing/bad-2"]["kind"]);
            Assert.Equal("Cannot generate top rail.", byKey["railing/bad-2"]["message"]);

            Assert.Equal("REVIT_TRANSACTION_ROLLED_BACK", byKey["roof/bad-3"]["code"]);
            Assert.Equal("roof", byKey["roof/bad-3"]["kind"]);
            Assert.Equal("Roof footprint lines cannot intersect.", byKey["roof/bad-3"]["message"]);
        }

        [Fact]
        public void EnrichRollbackException_FallsBackToLastElement_WhenFailuresAndBisectEmpty()
        {
            var elements = new List<Dictionary<string, object>>
            {
                MakeEl("wall/bad-1", "wall", level: "Level 1")
            };
            var lastEl = new LastElementContext
            {
                SyncKey = "wall/bad-1",
                Kind = "wall",
                Index = 0,
                Total = 1
            };

            var rollbackEx = BatchTransactionContext.BuildRollbackException(
                "RolledBack",
                new List<Dictionary<string, object>>(),
                lastElement: lastEl);

            Assert.False(ApplyKeepGoingHelper.HasResolvedFailureSyncKeys(rollbackEx.Context));

            var enriched = ApplyKeepGoingHelper.EnrichRollbackExceptionWithFailedElements(
                rollbackEx,
                elements,
                lastElement: lastEl);

            var failedList = Assert.IsType<List<object>>(enriched.Context["failed_elements"]);
            Assert.Single(failedList);
            var item = Assert.IsType<Dictionary<string, object>>(failedList[0]);
            Assert.Equal("wall/bad-1", item["sync_key"]);
            Assert.Equal("wall", item["kind"]);
            Assert.Contains("--keep-going", enriched.Hint);
            Assert.Contains("bisect_on_rollback", enriched.Hint);
        }

        [Fact]
        public void TryFindFailedDependency_DetectsHostParentDependsOnAndFailedLevel()
        {
            var failedKeys = new HashSet<string>(StringComparer.Ordinal) { "wall/bad-1", "beam/bad-2" };
            var failedLevels = new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "Level 2" };

            Assert.True(ApplyKeepGoingHelper.TryFindFailedDependency(
                MakeEl("door/D1", "family_instance", hostSyncKey: "wall/bad-1"),
                failedKeys, failedLevels, out var host1));
            Assert.Equal("wall/bad-1", host1);

            Assert.True(ApplyKeepGoingHelper.TryFindFailedDependency(
                MakeEl("railing/R1", "railing", parentSyncKey: "beam/bad-2"),
                failedKeys, failedLevels, out var host2));
            Assert.Equal("beam/bad-2", host2);

            Assert.True(ApplyKeepGoingHelper.TryFindFailedDependency(
                MakeEl("mep/P1", "pipe", dependsOn: new List<object> { "wall/ok-1", "wall/bad-1" }),
                failedKeys, failedLevels, out var host3));
            Assert.Equal("wall/bad-1", host3);

            Assert.True(ApplyKeepGoingHelper.TryFindFailedDependency(
                MakeEl("wall/on-bad-lvl", "wall", level: "Level 2"),
                failedKeys, failedLevels, out var host4));
            Assert.Equal("Level 2", host4);

            Assert.False(ApplyKeepGoingHelper.TryFindFailedDependency(
                MakeEl("wall/ok-1", "wall", level: "Level 1", hostSyncKey: "wall/ok-host"),
                failedKeys, failedLevels, out _));
        }

        [Fact]
        public void BuildKeepGoingReplayPlan_IsolatesCommitCulpritsAndPropagatesHostFailedTransitively()
        {
            // 20-element batch mixing:
            // - Direct Pass-1 failure: wall/bad-1 (SHORT_CURVE) + hosted door/on-bad-1 (HOST_FAILED)
            // - Commit-time failures isolated via RollbackBisector: wall/bad-2 & railing/bad-3
            // - Hosted dependent of wall/bad-2: window/on-bad-2 -> transitive child trim/on-win-2
            // - 14 clean elements (Level 1 + 13 valid walls)
            var elements = new List<Dictionary<string, object>>
            {
                MakeEl("level/L1", "level", name: "Level 1"),
                MakeEl("wall/bad-1", "wall", level: "Level 1"),
                MakeEl("door/on-bad-1", "family_instance", level: "Level 1", hostSyncKey: "wall/bad-1"),
                MakeEl("wall/bad-2", "wall", level: "Level 1"),
                MakeEl("window/on-bad-2", "family_instance", level: "Level 1", hostSyncKey: "wall/bad-2"),
                MakeEl("trim/on-win-2", "family_instance", level: "Level 1", parentSyncKey: "window/on-bad-2"),
                MakeEl("railing/bad-3", "railing", level: "Level 1")
            };
            for (int i = 1; i <= 13; i++)
                elements.Add(MakeEl($"wall/ok-{i}", "wall", level: "Level 1"));

            var directFailedKeys = new HashSet<string>(StringComparer.Ordinal) { "wall/bad-1", "door/on-bad-1" };
            var priorFailed = new List<ApplyFailedElement>
            {
                new ApplyFailedElement { SyncKey = "wall/bad-1", Kind = "wall", Code = "SHORT_CURVE", Message = "Too short." },
                ApplyKeepGoingHelper.BuildHostFailedElement("door/on-bad-1", "family_instance", "wall/bad-1")
            };

            // Build non-failed candidates for RollbackBisector
            var candidates = elements
                .Select((el, idx) => new BisectCandidate
                {
                    SyncKey = JsonCodec.GetString(el, "sync_key", string.Empty),
                    Kind = JsonCodec.GetString(el, "kind", string.Empty),
                    Index = idx
                })
                .Where(c => !directFailedKeys.Contains(c.SyncKey))
                .ToList();
            var candByIdx = candidates.ToDictionary(c => c.Index);

            IReadOnlyList<BisectCandidate> Expand(IReadOnlyList<BisectCandidate> subset) =>
                RollbackBisector.ExpandWithDependencies(elements, subset.Select(c => c.Index).ToList())
                    .Where(idx => candByIdx.ContainsKey(idx))
                    .Select(idx => candByIdx[idx])
                    .ToList();

            var commitCulpritKeys = new HashSet<string>(StringComparer.Ordinal) { "wall/bad-2", "railing/bad-3" };
            var bisectReport = RollbackBisector.FindCulprits(
                candidates,
                subset =>
                {
                    var expanded = Expand(subset);
                    var hit = expanded.FirstOrDefault(c => commitCulpritKeys.Contains(c.SyncKey));
                    return hit != null
                        ? BisectProbeResult.Fail($"Commit failure on {hit.SyncKey}")
                        : BisectProbeResult.Pass();
                },
                knownBatchFailure: BisectProbeResult.Fail("Batch commit rolled back"),
                expandDependencies: Expand);

            Assert.Equal(new List<string> { "wall/bad-2", "railing/bad-3" }, bisectReport.CulpritSyncKeys);

            var plan = ApplyKeepGoingHelper.BuildKeepGoingReplayPlan(
                elements,
                batchStartIndex: 0,
                batchProcessedEnd: elements.Count,
                previouslySkippedSyncKeys: null,
                priorFailedElements: priorFailed,
                bisectReport: bisectReport,
                rollbackContext: null);

            Assert.True(plan.NewCulpritsFound);
            Assert.Equal(14, plan.CleanElementCount);
            Assert.Equal(6, plan.AllFailedElements.Count);
            Assert.Equal(6, plan.AllSkipSyncKeys.Count);

            var failMap = plan.AllFailedElements.ToDictionary(f => f.SyncKey, StringComparer.Ordinal);
            Assert.Equal("SHORT_CURVE", failMap["wall/bad-1"].Code);
            Assert.Equal(ApplyKeepGoingHelper.HostFailedCode, failMap["door/on-bad-1"].Code);
            Assert.Equal("REVIT_TRANSACTION_ROLLED_BACK", failMap["wall/bad-2"].Code);
            Assert.Equal("REVIT_TRANSACTION_ROLLED_BACK", failMap["railing/bad-3"].Code);
            Assert.Equal(ApplyKeepGoingHelper.HostFailedCode, failMap["window/on-bad-2"].Code);
            Assert.Contains("wall/bad-2", failMap["window/on-bad-2"].Message);
            Assert.Equal(ApplyKeepGoingHelper.HostFailedCode, failMap["trim/on-win-2"].Code);
            Assert.Contains("window/on-bad-2", failMap["trim/on-win-2"].Message);

            // Clean indices must include Level 1 + wall/ok-1..wall/ok-13 and zero failed keys
            var cleanKeys = plan.CleanElementIndices
                .Select(i => JsonCodec.GetString(elements[i], "sync_key", string.Empty))
                .ToList();
            Assert.Contains("level/L1", cleanKeys);
            for (int i = 1; i <= 13; i++)
                Assert.Contains($"wall/ok-{i}", cleanKeys);
            Assert.DoesNotContain("wall/bad-1", cleanKeys);
            Assert.DoesNotContain("wall/bad-2", cleanKeys);
            Assert.DoesNotContain("window/on-bad-2", cleanKeys);
            Assert.DoesNotContain("trim/on-win-2", cleanKeys);
            Assert.DoesNotContain("railing/bad-3", cleanKeys);
        }

        [Fact]
        public void BuildKeepGoingReplayPlan_HandlesAllFailedLevelAndUnisolatableRollback()
        {
            var elements = new List<Dictionary<string, object>>
            {
                MakeEl("level/L1", "level", name: "Level 1"),
                MakeEl("wall/ok-1", "wall", level: "Level 1"),
                MakeEl("wall/ok-2", "wall", level: "Level 1")
            };

            // Case 1: Shared Level 1 fails -> all dependent walls marked HOST_FAILED, 0 clean elements remain
            var levelCulpritReport = new BisectReport { ProbeCount = 3 };
            levelCulpritReport.Culprits.Add(new BisectCulprit
            {
                SyncKey = "level/L1",
                Kind = "level",
                Index = 0,
                ErrorMessage = "Can't edit monitored level."
            });

            var allFailedPlan = ApplyKeepGoingHelper.BuildKeepGoingReplayPlan(
                elements, 0, elements.Count, null, null, levelCulpritReport, null);

            Assert.True(allFailedPlan.NewCulpritsFound);
            Assert.Equal(0, allFailedPlan.CleanElementCount);
            Assert.Equal(3, allFailedPlan.AllFailedElements.Count);
            Assert.Equal(ApplyKeepGoingHelper.HostFailedCode, allFailedPlan.AllFailedElements[1].Code);
            Assert.Equal(ApplyKeepGoingHelper.HostFailedCode, allFailedPlan.AllFailedElements[2].Code);
            Assert.False(ApplyKeepGoingHelper.ComputePartialSuccess(0, 0, 0, 0, allFailedPlan.AllFailedElements.Count));

            // Case 2: No isolatable culprit -> NewCulpritsFound must be false (prevent replay loop)
            var emptyReport = new BisectReport { ProbeCount = 3 };
            var unisolatablePlan = ApplyKeepGoingHelper.BuildKeepGoingReplayPlan(
                elements, 0, elements.Count, null, null, emptyReport, null);
            Assert.False(unisolatablePlan.NewCulpritsFound);
        }

        [Fact]
        public void ComputePartialSuccess_MatchesCreatedUpdatedAdoptedRecreatedAndFailedRules()
        {
            Assert.True(ApplyKeepGoingHelper.ComputePartialSuccess(18, 0, 0, 0, 2));
            Assert.True(ApplyKeepGoingHelper.ComputePartialSuccess(0, 3, 0, 0, 1));
            Assert.True(ApplyKeepGoingHelper.ComputePartialSuccess(0, 0, 1, 0, 1));
            Assert.True(ApplyKeepGoingHelper.ComputePartialSuccess(0, 0, 0, 1, 1));

            Assert.False(ApplyKeepGoingHelper.ComputePartialSuccess(20, 0, 0, 0, 0));
            Assert.False(ApplyKeepGoingHelper.ComputePartialSuccess(0, 0, 0, 0, 2));
            Assert.False(ApplyKeepGoingHelper.ComputePartialSuccess(0, 0, 0, 0, 0));
        }

        [Fact]
        public void ApplyBatch_PreservesFailedSyncKeysAndLevelNamesAcrossResumeAndReplaySnapshot()
        {
            var batch1 = new ApplyBatch(30_000, null);
            batch1.RecordFailedSyncKey("wall/bad-1");
            batch1.RecordFailedSyncKey("level/bad-lvl", "Level Bad");

            var snapshot = batch1.CreateReplaySnapshot();
            batch1.RecordFailedSyncKey("wall/mutated-after-snapshot");
            batch1.AdvanceTo(5);
            batch1.StopAt("elements");

            // Snapshot stays isolated at pre-batch index 0 without post-snapshot mutations
            Assert.Equal(0, snapshot.NextIndex);
            Assert.True(snapshot.Complete);
            Assert.Contains("wall/bad-1", snapshot.FailedSyncKeys);
            Assert.Contains("Level Bad", snapshot.FailedLevelNames);
            Assert.DoesNotContain("wall/mutated-after-snapshot", snapshot.FailedSyncKeys);

            // Resume token preserves failed keys & level names into batch 2
            var resumeToken = Assert.IsType<Dictionary<string, object>>(batch1.ToResult(20)["resume"]);
            var batch2 = new ApplyBatch(30_000, resumeToken);
            Assert.Equal(5, batch2.NextIndex);
            Assert.Contains("wall/bad-1", batch2.FailedSyncKeys);
            Assert.Contains("wall/mutated-after-snapshot", batch2.FailedSyncKeys);
            Assert.Contains("Level Bad", batch2.FailedLevelNames);
        }

        [Fact]
        public void IsTransactionRollbackException_IdentifiesOnlyRevitTransactionRollbackForMidLoopRethrow()
        {
            var rollbackEx = BatchTransactionContext.BuildRollbackException(
                "RolledBack",
                new List<Dictionary<string, object>>());
            Assert.True(ApplyKeepGoingHelper.IsTransactionRollbackException(rollbackEx));

            var shortCurveEx = new BimmuxException("SHORT_CURVE", "Curve too short.");
            Assert.False(ApplyKeepGoingHelper.IsTransactionRollbackException(shortCurveEx));
            Assert.False(ApplyKeepGoingHelper.IsTransactionRollbackException(new InvalidOperationException("generic")));
            Assert.False(ApplyKeepGoingHelper.IsTransactionRollbackException(null));
        }

        [Fact]
        public void PrepareForReplay_ResetsBudgetTimerAndCarriesUnvisitedSkippedCulpritsAcrossResumeBoundary()
        {
            // Simulate a batch snapshot whose original stopwatch has already exceeded a tiny budget (25 ms)
            var original = new ApplyBatch(budgetMs: 25, resume: null);
            var staleSnapshot = original.CreateReplaySnapshot();
            System.Threading.Thread.Sleep(40);
            Assert.True(staleSnapshot.ShouldStop(unitsDone: 1), "stale pre-bisect snapshot timer should be expired");

            var replayFailures = new List<ApplyFailedElement>
            {
                new ApplyFailedElement
                {
                    SyncKey = "wall/bad-1",
                    Kind = "wall",
                    Code = "SHORT_CURVE",
                    Message = "Too short."
                },
                new ApplyFailedElement
                {
                    SyncKey = "railing/bad-8",
                    Kind = "railing",
                    Code = "REVIT_TRANSACTION_ROLLED_BACK",
                    Message = "Invalid railing path."
                },
                ApplyKeepGoingHelper.BuildHostFailedElement("trim/on-bad-8", "family_instance", "railing/bad-8")
            };

            // PrepareForReplay right before recursive Apply gets a fresh stopwatch (not expired)
            // and seeds PendingSkippedFailures with all isolated culprits.
            var replayBatch = staleSnapshot.PrepareForReplay(replayFailures);
            Assert.True(replayBatch.ElapsedMilliseconds < staleSnapshot.ElapsedMilliseconds);
            Assert.Equal(3, replayBatch.PendingSkippedFailures.Count);

            // Simulate replay visiting wall/bad-1 (index 1), then stopping at a budget boundary at index 5
            // before reaching railing/bad-8 (index 8) and trim/on-bad-8 (index 9).
            replayBatch.RecordFailedSyncKey("wall/bad-1");
            replayBatch.AdvanceTo(5);
            replayBatch.StopAt("elements");

            Assert.DoesNotContain("wall/bad-1", replayBatch.PendingSkippedFailures.Keys);
            Assert.Contains("railing/bad-8", replayBatch.PendingSkippedFailures.Keys);
            Assert.Contains("trim/on-bad-8", replayBatch.PendingSkippedFailures.Keys);

            // Serialize via JSON round-trip (as CLI <-> daemon pipe does) and restore in batch 2
            var batchResult = replayBatch.ToResult(elementsTotal: 10);
            var serialized = JsonCodec.Serialize(batchResult);
            var roundTripped = JsonCodec.DeserializeObject(serialized);
            var resumeObj = JsonCodec.GetObject(roundTripped, "resume");

            var batch2 = new ApplyBatch(budgetMs: 30_000, resume: resumeObj);
            Assert.Equal(5, batch2.NextIndex);
            Assert.Contains("wall/bad-1", batch2.FailedSyncKeys);
            Assert.Equal(2, batch2.PendingSkippedFailures.Count);
            Assert.Equal("REVIT_TRANSACTION_ROLLED_BACK", batch2.PendingSkippedFailures["railing/bad-8"].Code);
            Assert.Equal("Invalid railing path.", batch2.PendingSkippedFailures["railing/bad-8"].Message);
            Assert.Equal(ApplyKeepGoingHelper.HostFailedCode, batch2.PendingSkippedFailures["trim/on-bad-8"].Code);
        }

        [Fact]
        public void ApplyAllFailedReplayPlan_PreservesFailedLevelNamesInResumeTokenForSubsequentBatches()
        {
            var elements = new List<Dictionary<string, object>>
            {
                MakeEl("level/L1", "level", name: "Level 1"),
                MakeEl("wall/W1", "wall", level: "Level 1"),
                MakeEl("wall/W2", "wall", level: "Level 1"),
                MakeEl("wall/W3", "wall", level: "Level 1")
            };

            // First batch processed [0..2) (level/L1 + wall/W1) and all elements in that slice failed
            var bisectReport = new BisectReport { ProbeCount = 2 };
            bisectReport.Culprits.Add(new BisectCulprit
            {
                SyncKey = "level/L1",
                Kind = "level",
                Index = 0,
                ErrorMessage = "Can't edit monitored level."
            });

            var replayPlan = ApplyKeepGoingHelper.BuildKeepGoingReplayPlan(
                elements,
                batchStartIndex: 0,
                batchProcessedEnd: 2,
                previouslySkippedSyncKeys: null,
                priorFailedElements: null,
                bisectReport: bisectReport,
                rollbackContext: null);

            Assert.Equal(0, replayPlan.CleanElementCount);
            Assert.Contains("Level 1", replayPlan.AllFailedLevelNames);

            var snapshot = new ApplyBatch(budgetMs: 30_000, resume: null);
            snapshot.ApplyAllFailedReplayPlan(replayPlan, batchProcessedEnd: 2, totalElements: elements.Count);

            Assert.False(snapshot.Complete);
            Assert.Equal(2, snapshot.NextIndex);
            Assert.Contains("level/L1", snapshot.FailedSyncKeys);
            Assert.Contains("wall/W1", snapshot.FailedSyncKeys);
            Assert.Contains("Level 1", snapshot.FailedLevelNames);

            // Round-trip resume token into batch 2 and verify wall/W2 (index 2) gets HOST_FAILED
            var resumeToken = Assert.IsType<Dictionary<string, object>>(snapshot.ToResult(elements.Count)["resume"]);
            var batch2 = new ApplyBatch(budgetMs: 30_000, resume: resumeToken);
            Assert.Contains("Level 1", batch2.FailedLevelNames);
            Assert.True(ApplyKeepGoingHelper.TryFindFailedDependency(
                elements[2],
                batch2.FailedSyncKeys,
                batch2.FailedLevelNames,
                out var failedHost));
            Assert.Equal("Level 1", failedHost);
        }

        [Fact]
        public void BuildRollbackExceptionFromReport_ReusesSingleBisectReportWithoutReRunningProbes()
        {
            var originalEx = BatchTransactionContext.BuildRollbackException(
                "RolledBack",
                new List<Dictionary<string, object>>());
            var emptyReport = new BisectReport { ProbeCount = 5 };
            var lastEl = new LastElementContext { SyncKey = "wall/W1", Kind = "wall", Index = 0, Total = 4 };

            var reusedEx = SyncEngine.BuildRollbackExceptionFromReport(originalEx, emptyReport, lastEl);
            Assert.Equal("REVIT_TRANSACTION_ROLLED_BACK", reusedEx.ErrorCode);
            Assert.Equal(5, reusedEx.Context["bisect_probes"]);
        }

        [Fact]
        public void CanShortCircuitAllFailedSlice_DoesNotDropRemainingElementsWhenBatchDisabled()
        {
            // --batch-seconds 0 (batchEnabled=false) with mid-loop rollback at element 0 of 10:
            // MUST NOT short-circuit so elements [1..10) still run via replay.
            Assert.False(ApplyKeepGoingHelper.CanShortCircuitAllFailedSlice(
                cleanElementCount: 0, batchEnabled: false, batchProcessedEnd: 1, totalElements: 10));

            // --batch-seconds 0 at the end of the model (all 10 elements processed and failed):
            // safe to short-circuit.
            Assert.True(ApplyKeepGoingHelper.CanShortCircuitAllFailedSlice(
                cleanElementCount: 0, batchEnabled: false, batchProcessedEnd: 10, totalElements: 10));

            // Batched mode (batchEnabled=true) with remaining elements: safe to short-circuit because
            // CLI resume loop continues with [batchProcessedEnd..totalElements).
            Assert.True(ApplyKeepGoingHelper.CanShortCircuitAllFailedSlice(
                cleanElementCount: 0, batchEnabled: true, batchProcessedEnd: 1, totalElements: 10));

            // Whenever clean elements remain in the slice, never short-circuit.
            Assert.False(ApplyKeepGoingHelper.CanShortCircuitAllFailedSlice(
                cleanElementCount: 3, batchEnabled: true, batchProcessedEnd: 10, totalElements: 10));
            Assert.False(ApplyKeepGoingHelper.CanShortCircuitAllFailedSlice(
                cleanElementCount: 3, batchEnabled: false, batchProcessedEnd: 10, totalElements: 10));
        }

        [Fact]
        public void ApplyAllFailedReplayPlan_PreservesUnvisitedPendingSkippedFailuresForLaterBatches()
        {
            // Simulate batch 2 resuming at index 5 with an unvisited culprit at index 8 carried from batch 1
            var elements = new List<Dictionary<string, object>>();
            for (int i = 0; i < 10; i++)
                elements.Add(MakeEl($"wall/W{i}", "wall", level: "Level 1"));
            elements[6] = MakeEl("door/D6", "family_instance", level: "Level 1", hostSyncKey: "wall/W5");
            elements[8] = MakeEl("railing/bad-8", "railing", level: "Level 1");

            var batch2Snapshot = new ApplyBatch(budgetMs: 30_000, resume: null);
            batch2Snapshot.AdvanceTo(5);
            batch2Snapshot.PendingSkippedFailures["railing/bad-8"] = new ApplyFailedElement
            {
                SyncKey = "railing/bad-8",
                Kind = "railing",
                Code = "REVIT_TRANSACTION_ROLLED_BACK",
                Message = "Invalid railing path from earlier bisection."
            };

            // Batch 2 processed [5..7) (wall/W5 + hosted door/D6) and rolled back on wall/W5
            var bisectReport = new BisectReport { ProbeCount = 2 };
            bisectReport.Culprits.Add(new BisectCulprit
            {
                SyncKey = "wall/W5",
                Kind = "wall",
                Index = 5,
                ErrorMessage = "Invalid wall sketch."
            });

            var effectivePreSkipped = new HashSet<string>(batch2Snapshot.PendingSkippedFailures.Keys, StringComparer.Ordinal);
            var replayPlan = ApplyKeepGoingHelper.BuildKeepGoingReplayPlan(
                elements,
                batchStartIndex: 5,
                batchProcessedEnd: 7,
                previouslySkippedSyncKeys: effectivePreSkipped,
                priorFailedElements: null,
                bisectReport: bisectReport,
                rollbackContext: null);

            Assert.True(replayPlan.NewCulpritsFound);
            Assert.Equal(0, replayPlan.CleanElementCount);
            Assert.Contains("railing/bad-8", replayPlan.AllSkipSyncKeys);
            Assert.Equal(2, replayPlan.AllFailedElements.Count);

            batch2Snapshot.ApplyAllFailedReplayPlan(replayPlan, batchProcessedEnd: 7, totalElements: elements.Count);

            // wall/W5 & door/D6 recorded as failed; unvisited railing/bad-8 MUST remain in PendingSkippedFailures!
            Assert.Contains("wall/W5", batch2Snapshot.FailedSyncKeys);
            Assert.Contains("door/D6", batch2Snapshot.FailedSyncKeys);
            Assert.DoesNotContain("railing/bad-8", batch2Snapshot.FailedSyncKeys);
            Assert.Contains("railing/bad-8", batch2Snapshot.PendingSkippedFailures.Keys);

            // Verify JSON resume round-trip into batch 3 keeps railing/bad-8 intact
            var roundTripped = JsonCodec.DeserializeObject(JsonCodec.Serialize(batch2Snapshot.ToResult(elements.Count)));
            var batch3 = new ApplyBatch(budgetMs: 30_000, resume: JsonCodec.GetObject(roundTripped, "resume"));
            Assert.Equal(7, batch3.NextIndex);
            Assert.Contains("wall/W5", batch3.FailedSyncKeys);
            Assert.Contains("door/D6", batch3.FailedSyncKeys);
            Assert.Contains("railing/bad-8", batch3.PendingSkippedFailures.Keys);
            Assert.Equal("Invalid railing path from earlier bisection.", batch3.PendingSkippedFailures["railing/bad-8"].Message);
        }
    }
}
