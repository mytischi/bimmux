using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless pure-managed tests covering:
    /// - Issue #26: BimmuxOwnershipSchema immutability, adopted_native preservation, and prune guard
    /// - PR #22 safety note: FinishAnnotationColors view ExtensibleStorage write resilience
    /// - Issue #27: Accurate partial-commit reporting after early TransactionGroup assimilation
    /// - ARC-213: HOSTED_ANNOTATIONS_LOST and check-failure structured warning builders
    /// Zero RevitAPI.dll runtime dependency.
    /// </summary>
    public class OwnershipPartialCommitAndGuardsTests
    {
        // ------------------------------------------------------------------
        // Issue #26: Ownership schema & prune protection for adopted_native
        // ------------------------------------------------------------------

        [Fact]
        public void Issue26_OwnershipSchemaGuid_IsDistinctFromImmutableTrackSchemaGuid()
        {
            Assert.Equal(new Guid("B4C28E91-7F3A-4D52-9B10-6E2A8C1D0002"), ElementTracker.SchemaGuid);
            Assert.Equal(new Guid("B4C28E91-7F3A-4D52-9B10-6E2A8C1D0005"), ElementTracker.OwnershipSchemaGuid);
            Assert.NotEqual(ElementTracker.SchemaGuid, ElementTracker.OwnershipSchemaGuid);
            Assert.NotEqual(ElementTracker.RampSpecSchemaGuid, ElementTracker.OwnershipSchemaGuid);
            Assert.NotEqual(ElementTracker.ColorOverridesSchemaGuid, ElementTracker.OwnershipSchemaGuid);
        }

        [Fact]
        public void Issue26_ResolveEffectiveOriginOwner_NeverOverwritesAdoptedNative()
        {
            // adopted_native is sticky regardless of later requests
            Assert.Equal(
                ElementTracker.OriginOwnerAdoptedNative,
                ElementTracker.ResolveEffectiveOriginOwner(ElementTracker.OriginOwnerAdoptedNative, ElementTracker.OriginOwnerBimmuxCreated));
            Assert.Equal(
                ElementTracker.OriginOwnerAdoptedNative,
                ElementTracker.ResolveEffectiveOriginOwner(" ADOPTED_NATIVE ", ElementTracker.OriginOwnerBimmuxCreated));
            Assert.Equal(
                ElementTracker.OriginOwnerAdoptedNative,
                ElementTracker.ResolveEffectiveOriginOwner(ElementTracker.OriginOwnerAdoptedNative, null));
            Assert.Equal(
                ElementTracker.OriginOwnerAdoptedNative,
                ElementTracker.ResolveEffectiveOriginOwner(ElementTracker.OriginOwnerAdoptedNative, string.Empty));

            // Normal transitions for non-adopted elements
            Assert.Equal(
                ElementTracker.OriginOwnerBimmuxCreated,
                ElementTracker.ResolveEffectiveOriginOwner(null, ElementTracker.OriginOwnerBimmuxCreated));
            Assert.Equal(
                ElementTracker.OriginOwnerBimmuxCreated,
                ElementTracker.ResolveEffectiveOriginOwner(ElementTracker.OriginOwnerBimmuxCreated, null));
            Assert.Null(ElementTracker.ResolveEffectiveOriginOwner(null, null));
        }

        [Fact]
        public void Issue26_DetermineOriginOwnerForWrite_ClassifiesAdoptedNativeCreatedAndLegacyAccurately()
        {
            // Native element adopted by UniqueId with no prior BimmuxTrackSchema -> adopted_native
            Assert.Equal(
                ElementTracker.OriginOwnerAdoptedNative,
                ElementTracker.DetermineOriginOwnerForWrite(
                    existingOriginOwner: null,
                    adoptedByUniqueId: true,
                    hadPriorTrackRecord: false,
                    itemAction: "updated_in_place"));

            // Native element adopted by UniqueId even when Upsert falls back to recreate -> adopted_native
            Assert.Equal(
                ElementTracker.OriginOwnerAdoptedNative,
                ElementTracker.DetermineOriginOwnerForWrite(
                    existingOriginOwner: null,
                    adoptedByUniqueId: true,
                    hadPriorTrackRecord: false,
                    itemAction: "recreated"));

            // Untracked native Revit Level/Grid adopted by name -> adopted_native
            Assert.Equal(
                ElementTracker.OriginOwnerAdoptedNative,
                ElementTracker.DetermineOriginOwnerForWrite(
                    existingOriginOwner: null,
                    adoptedByUniqueId: false,
                    hadPriorTrackRecord: false,
                    itemAction: "adopted"));

            // Re-keyed bimmux-created Level (already had BimmuxTrackSchema) -> keeps bimmux_created
            Assert.Equal(
                ElementTracker.OriginOwnerBimmuxCreated,
                ElementTracker.DetermineOriginOwnerForWrite(
                    existingOriginOwner: ElementTracker.OriginOwnerBimmuxCreated,
                    adoptedByUniqueId: false,
                    hadPriorTrackRecord: true,
                    itemAction: "adopted"));

            // Brand-new element created by bimmux -> bimmux_created
            Assert.Equal(
                ElementTracker.OriginOwnerBimmuxCreated,
                ElementTracker.DetermineOriginOwnerForWrite(
                    existingOriginOwner: null,
                    adoptedByUniqueId: false,
                    hadPriorTrackRecord: false,
                    itemAction: "created"));

            // Subsequent update/recreate of an adopted_native element -> always preserves adopted_native
            Assert.Equal(
                ElementTracker.OriginOwnerAdoptedNative,
                ElementTracker.DetermineOriginOwnerForWrite(
                    existingOriginOwner: ElementTracker.OriginOwnerAdoptedNative,
                    adoptedByUniqueId: false,
                    hadPriorTrackRecord: true,
                    itemAction: "updated_in_place"));
            Assert.Equal(
                ElementTracker.OriginOwnerAdoptedNative,
                ElementTracker.DetermineOriginOwnerForWrite(
                    existingOriginOwner: ElementTracker.OriginOwnerAdoptedNative,
                    adoptedByUniqueId: false,
                    hadPriorTrackRecord: true,
                    itemAction: "recreated"));

            // Legacy tracked element without OwnershipSchema -> stays null (prunable for backward compatibility)
            Assert.Null(
                ElementTracker.DetermineOriginOwnerForWrite(
                    existingOriginOwner: null,
                    adoptedByUniqueId: false,
                    hadPriorTrackRecord: true,
                    itemAction: "updated_in_place"));
        }

        [Fact]
        public void Issue26_IsPrunable_BlocksAdoptedNative_AllowsBimmuxCreatedAndLegacyNull()
        {
            var seen = new HashSet<string>(StringComparer.Ordinal) { "wall/kept" };

            // Adopted native element removed from IR -> NEVER prunable, flagged for PRUNE_SKIPPED_ADOPTED_NATIVE
            Assert.False(SyncEngine.IsPrunable(
                "wall/native_01", "bimcraft", "bimcraft", seen,
                trackedOriginOwner: ElementTracker.OriginOwnerAdoptedNative));
            Assert.True(SyncEngine.IsPruneSkippedAdoptedNative(
                "wall/native_01", "bimcraft", "bimcraft", seen,
                trackedOriginOwner: ElementTracker.OriginOwnerAdoptedNative));

            // Case-insensitive adopted_native check
            Assert.False(SyncEngine.IsPrunable(
                "wall/native_02", "bimcraft", "bimcraft", seen,
                trackedOriginOwner: "ADOPTED_NATIVE"));
            Assert.True(SyncEngine.IsPruneSkippedAdoptedNative(
                "wall/native_02", "bimcraft", "bimcraft", seen,
                trackedOriginOwner: "ADOPTED_NATIVE"));

            // Adopted native element that would NOT be pruned anyway (still seen, other source, or outside --only)
            // -> IsPruneSkippedAdoptedNative must be false so no spurious warning is emitted
            Assert.False(SyncEngine.IsPruneSkippedAdoptedNative(
                "wall/kept", "bimcraft", "bimcraft", seen,
                trackedOriginOwner: ElementTracker.OriginOwnerAdoptedNative));
            Assert.False(SyncEngine.IsPruneSkippedAdoptedNative(
                "wall/native_01", "other_source", "bimcraft", seen,
                trackedOriginOwner: ElementTracker.OriginOwnerAdoptedNative));
            Assert.False(SyncEngine.IsPruneSkippedAdoptedNative(
                "wall/native_01", "bimcraft", "bimcraft", seen,
                onlyPatterns: new List<string> { "door/*" },
                trackedOriginOwner: ElementTracker.OriginOwnerAdoptedNative));
            Assert.False(SyncEngine.IsPruneSkippedAdoptedNative(
                "wall/native_01", "bimcraft", "bimcraft", seen,
                trackedElementId: 42L,
                protectedElementIds: new HashSet<long> { 42L },
                trackedOriginOwner: ElementTracker.OriginOwnerAdoptedNative));

            // bimmux_created element removed from IR -> prunable, not skipped-adopted
            Assert.True(SyncEngine.IsPrunable(
                "wall/created_01", "bimcraft", "bimcraft", seen,
                trackedOriginOwner: ElementTracker.OriginOwnerBimmuxCreated));
            Assert.False(SyncEngine.IsPruneSkippedAdoptedNative(
                "wall/created_01", "bimcraft", "bimcraft", seen,
                trackedOriginOwner: ElementTracker.OriginOwnerBimmuxCreated));

            // Legacy tracked element (origin_owner == null) -> prunable as before
            Assert.True(SyncEngine.IsPrunable(
                "wall/legacy_01", "bimcraft", "bimcraft", seen,
                trackedOriginOwner: null));
            Assert.False(SyncEngine.IsPruneSkippedAdoptedNative(
                "wall/legacy_01", "bimcraft", "bimcraft", seen,
                trackedOriginOwner: null));
        }

        [Fact]
        public void Issue26_BuildPruneSkippedAdoptedNativeWarning_EmitsStructuredPayload()
        {
            var warn = SyncEngine.BuildPruneSkippedAdoptedNativeWarning("wall/native_01", 12345L, "Walls");

            Assert.Equal("prune", warn["source"]);
            Assert.Equal("warning", warn["severity"]);
            Assert.Equal("PRUNE_SKIPPED_ADOPTED_NATIVE", warn["code"]);
            Assert.Equal("wall/native_01", warn["sync_key"]);
            Assert.Equal("Walls", warn["kind"]);
            Assert.Equal(12345L, warn["element_id"]);
            Assert.Equal(ElementTracker.OriginOwnerAdoptedNative, warn["origin_owner"]);
            string msg = Assert.IsType<string>(warn["message"]);
            Assert.Contains("wall/native_01", msg);
            Assert.Contains("12345", msg);
            Assert.Contains("adopted_native", msg);
        }

        [Fact]
        public void Issue26_AdoptedNativeSurvivesCascadeDeleteHostRecreationAndBatchedResume()
        {
            // 1) Tracked adopted_native door cascade-deleted when its host wall is recreated in the same run:
            //    existing is cleared to null and Upsert creates a fresh FamilyInstance (Action = "created"),
            //    yet the saved invalidatedTrackedOwner must keep it adopted_native.
            string priorFromInvalidated = SyncEngine.ResolvePriorOriginOwnerForElement(
                liveElementOwner: null,
                invalidatedTrackedOwner: ElementTracker.OriginOwnerAdoptedNative,
                preservedInBatchAsAdoptedNative: false,
                targetElementStoredOwner: null);
            Assert.Equal(ElementTracker.OriginOwnerAdoptedNative, priorFromInvalidated);
            Assert.Equal(
                ElementTracker.OriginOwnerAdoptedNative,
                ElementTracker.DetermineOriginOwnerForWrite(
                    existingOriginOwner: priorFromInvalidated,
                    adoptedByUniqueId: false,
                    hadPriorTrackRecord: true,
                    itemAction: "created"));

            // 2) Untracked native door whose host wall was recreated before the door was adopted in the same run:
            //    PrescanAdoptedNativeKeys recorded its sync_key before mutations started.
            string priorFromPrescan = SyncEngine.ResolvePriorOriginOwnerForElement(
                liveElementOwner: null,
                invalidatedTrackedOwner: null,
                preservedInBatchAsAdoptedNative: true,
                targetElementStoredOwner: null);
            Assert.Equal(ElementTracker.OriginOwnerAdoptedNative, priorFromPrescan);
            Assert.Equal(
                ElementTracker.OriginOwnerAdoptedNative,
                ElementTracker.DetermineOriginOwnerForWrite(
                    existingOriginOwner: priorFromPrescan,
                    adoptedByUniqueId: false,
                    hadPriorTrackRecord: false,
                    itemAction: "created"));

            // 3) Batched apply: host wall recreated in part 1, adopted_native door recreated in part 2 after resume.
            var part1 = new ApplyBatch(1000, null);
            part1.PreserveAdoptedNativeKey("door/native_D1");
            part1.PreserveAdoptedNativeKey("window/native_W2");
            part1.AdvanceTo(1);
            part1.StopAt("elements");
            var resumeToken = Assert.IsType<Dictionary<string, object>>(part1.ToResult(5)["resume"]);

            var part2 = new ApplyBatch(1000, resumeToken);
            Assert.Contains("door/native_D1", part2.PreservedAdoptedNativeKeys);
            Assert.Contains("window/native_W2", part2.PreservedAdoptedNativeKeys);
            Assert.DoesNotContain("door/brand_new", part2.PreservedAdoptedNativeKeys);

            string priorInPart2 = SyncEngine.ResolvePriorOriginOwnerForElement(
                liveElementOwner: null,
                invalidatedTrackedOwner: null,
                preservedInBatchAsAdoptedNative: part2.PreservedAdoptedNativeKeys.Contains("door/native_D1"));
            Assert.Equal(
                ElementTracker.OriginOwnerAdoptedNative,
                ElementTracker.DetermineOriginOwnerForWrite(priorInPart2, false, false, "created"));

            // 4) Non-adopted element created fresh or invalidated from bimmux_created stays bimmux_created.
            string brandNewPrior = SyncEngine.ResolvePriorOriginOwnerForElement(null, null, false, null);
            Assert.Null(brandNewPrior);
            Assert.Equal(
                ElementTracker.OriginOwnerBimmuxCreated,
                ElementTracker.DetermineOriginOwnerForWrite(brandNewPrior, false, false, "created"));

            string bimmuxInvalidatedPrior = SyncEngine.ResolvePriorOriginOwnerForElement(
                null, ElementTracker.OriginOwnerBimmuxCreated, false, null);
            Assert.Equal(ElementTracker.OriginOwnerBimmuxCreated, bimmuxInvalidatedPrior);
            Assert.Equal(
                ElementTracker.OriginOwnerBimmuxCreated,
                ElementTracker.DetermineOriginOwnerForWrite(bimmuxInvalidatedPrior, false, true, "created"));
        }

        // ------------------------------------------------------------------
        // PR #22 safety note: FinishAnnotationColors view ES write resilience
        // ------------------------------------------------------------------

        [Fact]
        public void Pr22_TryRunViewColorStorageWrite_CatchesWorksharedExceptionAndEmitsWarning()
        {
            var warnings = new List<Dictionary<string, object>>();

            bool ok = BimBuilder.TryRunViewColorStorageWrite(
                "Level 1",
                () => { },
                warnings);
            Assert.True(ok);
            Assert.Empty(warnings);

            bool failed = BimBuilder.TryRunViewColorStorageWrite(
                "3D Coordination",
                () => throw new InvalidOperationException("View is currently owned by another user."),
                warnings);
            Assert.False(failed);
            Assert.Single(warnings);

            var w = warnings[0];
            Assert.Equal("color_applier", w["source"]);
            Assert.Equal("warning", w["severity"]);
            Assert.Equal("VIEW_COLOR_STORAGE_WRITE_FAILED", w["code"]);
            string msg = Assert.IsType<string>(w["message"]);
            Assert.Contains("3D Coordination", msg);
            Assert.Contains("owned by another user", msg);
        }

        // ------------------------------------------------------------------
        // Issue #27: Accurate partial-commit reporting after early assimilation
        // ------------------------------------------------------------------

        [Fact]
        public void Issue27_FailureBeforeAnyAssimilation_MarksRolledBackWithZeroCommitted()
        {
            var tracker = new BatchCommitTracker();
            tracker.BeginElement();
            tracker.RecordElementMutated();
            tracker.BeginElement();
            tracker.RecordElementMutated();

            Assert.False(tracker.HasCommittedBeforeCurrentGroup);
            Assert.Equal(0, tracker.AssimilatedCount);
            Assert.Equal(0, tracker.CommittedElementsBeforeCurrentGroup);
            Assert.Equal(2, tracker.MutatedInCurrentGroup);

            var progress = new ApplyProgressTracker();
            progress.SetTotals(0, 5);
            progress.SetPhase("elements");
            progress.SetElementsProcessed(3);
            var warnings = new List<Dictionary<string, object>>();

            var wrapped = SyncEngine.RecordApplyFailure(
                new InvalidOperationException("Boom before assimilation"),
                progress,
                tracker,
                warnings);

            Assert.Null(wrapped);
            Assert.Empty(warnings);

            var snap = progress.ToSnapshot(started: true, completed: true);
            Assert.Equal("rolled_back", snap["phase"]);
            Assert.True(Assert.IsType<bool>(snap["rolled_back"]));
            Assert.False(Assert.IsType<bool>(snap["partially_applied"]));
            Assert.Equal(0, Assert.IsType<int>(snap["committed_elements"]));
            Assert.Equal(0, Assert.IsType<int>(snap["assimilated_groups"]));
        }

        [Fact]
        public void Issue27_FailureAfterEarlyStairAssimilation_ReportsPartiallyAppliedAndRealCount()
        {
            var tracker = new BatchCommitTracker();
            var progress = new ApplyProgressTracker();
            progress.SetTotals(0, 4);
            progress.SetPhase("elements");

            // Element 1: Wall committed in Group 1
            tracker.BeginElement();
            tracker.RecordElementMutated();
            progress.SetElementsProcessed(1);

            // Element 2: Stair triggers RunOutsideTransactionGroup:
            //   1) Group 1 assimilated -> wall (1) permanently committed
            //   2) StairsEditScope commits stair outside group -> stair (2) permanently committed
            //   3) RecordElementMutated after ElementTracker.Write does NOT double-count stair
            tracker.BeginElement();
            tracker.RecordGroupAssimilated();
            progress.RecordEarlyCommit(tracker.CommittedElementsBeforeCurrentGroup, tracker.AssimilatedCount);
            tracker.RecordOutsideGroupActionCommitted();
            progress.RecordEarlyCommit(tracker.CommittedElementsBeforeCurrentGroup, tracker.AssimilatedCount);
            tracker.RecordElementMutated();
            progress.SetElementsProcessed(2);

            Assert.True(tracker.HasCommittedBeforeCurrentGroup);
            Assert.Equal(1, tracker.AssimilatedCount);
            Assert.Equal(2, tracker.CommittedElementsBeforeCurrentGroup);
            Assert.Equal(0, tracker.MutatedInCurrentGroup);

            // Element 3: Wall 2 created inside Group 2 (will be rolled back when Element 4 aborts!)
            tracker.BeginElement();
            tracker.RecordElementMutated();
            progress.SetElementsProcessed(3);
            Assert.Equal(1, tracker.MutatedInCurrentGroup);

            // Element 4: Unhandled exception aborts SyncEngine.Apply
            progress.SetElementsProcessed(4);
            var warnings = new List<Dictionary<string, object>>();
            var wrapped = SyncEngine.RecordApplyFailure(
                new InvalidOperationException("Unhandled failure after stair"),
                progress,
                tracker,
                warnings);

            Assert.NotNull(wrapped);
            Assert.Contains("Unhandled failure after stair", wrapped.Message);
            Assert.Contains("Partial commit: 2 element(s) across 1 earlier assimilated TransactionGroup(s)", wrapped.Message);
            Assert.Equal("partially_applied", wrapped.Context["phase"]);
            Assert.True(Assert.IsType<bool>(wrapped.Context["partially_applied"]));
            Assert.False(Assert.IsType<bool>(wrapped.Context["rolled_back"]));
            Assert.True(Assert.IsType<bool>(wrapped.Context["current_group_rolled_back"]));
            Assert.Equal(2, Assert.IsType<int>(wrapped.Context["committed_elements"]));
            Assert.Equal(1, Assert.IsType<int>(wrapped.Context["assimilated_groups"]));
            Assert.Contains("2 element(s)", Assert.IsType<string>(wrapped.Context["rollback_notice"]));

            // Progress snapshot must NOT claim rolled_back with committed=0
            var snap = progress.ToSnapshot(started: true, completed: true);
            Assert.Equal("partially_applied", snap["phase"]);
            Assert.True(Assert.IsType<bool>(snap["partially_applied"]));
            Assert.False(Assert.IsType<bool>(snap["rolled_back"]));
            Assert.Equal(2, Assert.IsType<int>(snap["committed_elements"]));
            Assert.Equal(1, Assert.IsType<int>(snap["assimilated_groups"]));

            // Structured warning emitted
            Assert.Single(warnings);
            Assert.Equal("PARTIAL_COMMIT_AFTER_EARLY_ASSIMILATION", warnings[0]["code"]);
            Assert.Equal(2, Assert.IsType<int>(warnings[0]["committed_elements"]));
            Assert.Equal(1, Assert.IsType<int>(warnings[0]["assimilated_groups"]));

            // Timeout outcome helper also reflects partially_applied cleanly
            var timeoutOutcome = ApplyProgressTracker.BuildTimeoutOutcome(120000, started: true, completed: true, snap);
            Assert.Contains("partially_applied", timeoutOutcome.ErrorMessage);
            Assert.Contains("committed=2", timeoutOutcome.ErrorMessage);
            Assert.Contains("rolled_back=False", timeoutOutcome.ErrorMessage);
            Assert.Contains("partially_applied=True", timeoutOutcome.ErrorMessage);
        }

        [Fact]
        public void Issue27_MultipleAssimilationsAndFailedOutsideAction_CountsOnlyActuallyCommittedElements()
        {
            var tracker = new BatchCommitTracker();

            // Group 1: 2 walls
            tracker.BeginElement();
            tracker.RecordElementMutated();
            tracker.BeginElement();
            tracker.RecordElementMutated();

            // Stair 1: Group 1 assimilated (2), stair fails (no RecordOutsideGroupActionCommitted)
            tracker.BeginElement();
            tracker.RecordGroupAssimilated();
            Assert.Equal(1, tracker.AssimilatedCount);
            Assert.Equal(2, tracker.CommittedElementsBeforeCurrentGroup);

            // Group 2: 1 floor
            tracker.BeginElement();
            tracker.RecordElementMutated();

            // Stair 2: Group 2 assimilated (+1 => 3), stair succeeds (+1 => 4)
            tracker.BeginElement();
            tracker.RecordGroupAssimilated();
            tracker.RecordOutsideGroupActionCommitted();
            tracker.RecordElementMutated();

            Assert.True(tracker.HasCommittedBeforeCurrentGroup);
            Assert.Equal(2, tracker.AssimilatedCount);
            Assert.Equal(4, tracker.CommittedElementsBeforeCurrentGroup);
            Assert.Equal(0, tracker.MutatedInCurrentGroup);
        }

        // ------------------------------------------------------------------
        // ARC-213: HOSTED_ANNOTATIONS_LOST guard filter types & warning formatting
        // ------------------------------------------------------------------

        [Fact]
        public void Arc213_HostedAnnotationFilterTypes_ExcludeAllRevitUnsupportedClassFilterSubclasses()
        {
            Assert.Equal(
                new[]
                {
                    "Autodesk.Revit.DB.Dimension",
                    "Autodesk.Revit.DB.IndependentTag",
                    "Autodesk.Revit.DB.SpatialElementTag"
                },
                BimBuilder.HostedAnnotationFilterTypeNames);

            // Documented Revit ElementClassFilter / ElementMulticlassFilter unsupported types that throw ArgumentException.
            var unsupportedFilterTypes = new HashSet<string>(StringComparer.Ordinal)
            {
                "Autodesk.Revit.DB.Architecture.Room",
                "Autodesk.Revit.DB.Architecture.RoomTag",
                "Autodesk.Revit.DB.Architecture.RoomTagType",
                "Autodesk.Revit.DB.Area",
                "Autodesk.Revit.DB.AreaTag",
                "Autodesk.Revit.DB.AreaTagType",
                "Autodesk.Revit.DB.Mechanical.Space",
                "Autodesk.Revit.DB.Mechanical.SpaceTag",
                "Autodesk.Revit.DB.Mechanical.SpaceTagType",
                "Autodesk.Revit.DB.CombinableElement",
                "Autodesk.Revit.DB.Mullion",
                "Autodesk.Revit.DB.Panel",
                "Autodesk.Revit.DB.AnnotationSymbol",
                "Autodesk.Revit.DB.AnnotationSymbolType"
            };

            foreach (var typeName in BimBuilder.HostedAnnotationFilterTypeNames)
            {
                Assert.DoesNotContain(typeName, unsupportedFilterTypes);
                Assert.DoesNotContain("RoomTag", typeName, StringComparison.Ordinal);
                Assert.DoesNotContain("AreaTag", typeName, StringComparison.Ordinal);
                Assert.DoesNotContain("SpaceTag", typeName, StringComparison.Ordinal);
            }
        }

        [Fact]
        public void Arc213_BuildHostedAnnotationsLostWarning_IncludesSyncKeyCountBreakdownAndDeduplicatedViews()
        {
            var warn = BimBuilder.BuildHostedAnnotationsLostWarning(
                syncKey: "wall/W-101",
                elementId: 400123L,
                dependentCount: 3,
                affectedViewNames: new[] { "Section A", "Level 1 - Floor Plan", "section a", "   ", null },
                dimensionCount: 2,
                tagCount: 1);

            Assert.Equal("bim_builder", warn["source"]);
            Assert.Equal("warning", warn["severity"]);
            Assert.Equal("HOSTED_ANNOTATIONS_LOST", warn["code"]);
            Assert.Equal("wall/W-101", warn["sync_key"]);
            Assert.Equal(400123L, warn["element_id"]);
            Assert.Equal(3, warn["dependent_count"]);
            Assert.Equal(2, warn["dimension_count"]);
            Assert.Equal(1, warn["tag_count"]);

            var views = Assert.IsType<List<object>>(warn["affected_views"]);
            Assert.Equal(new object[] { "Level 1 - Floor Plan", "Section A" }, views);

            string msg = Assert.IsType<string>(warn["message"]);
            Assert.Contains("wall/W-101", msg);
            Assert.Contains("400123", msg);
            Assert.Contains("3 hosted annotation(s)", msg);
            Assert.Contains("2 dimension(s), 1 tag(s)", msg);
            Assert.Contains("Level 1 - Floor Plan, Section A", msg);
        }

        [Fact]
        public void Arc213_BuildHostedAnnotationsLostWarning_HandlesEmptyViewNamesAndCheckFailure()
        {
            var noViews = BimBuilder.BuildHostedAnnotationsLostWarning(
                syncKey: "room/R-01",
                elementId: 5001L,
                dependentCount: 1,
                affectedViewNames: null,
                dimensionCount: 0,
                tagCount: 1);

            Assert.Empty(Assert.IsType<List<object>>(noViews["affected_views"]));
            Assert.False(noViews.ContainsKey("dimension_count"));
            Assert.Equal(1, noViews["tag_count"]);
            string msg = Assert.IsType<string>(noViews["message"]);
            Assert.Contains("room/R-01", msg);
            Assert.Contains("1 hosted annotation(s) (1 tag(s)).", msg);
            Assert.DoesNotContain("in view(s)", msg);

            var failed = BimBuilder.BuildHostedAnnotationsCheckFailedWarning(
                "area/A-01",
                6002L,
                "Element is no longer valid.");
            Assert.Equal("bim_builder", failed["source"]);
            Assert.Equal("warning", failed["severity"]);
            Assert.Equal("HOSTED_ANNOTATIONS_CHECK_FAILED", failed["code"]);
            Assert.Equal("area/A-01", failed["sync_key"]);
            Assert.Equal(6002L, failed["element_id"]);
            Assert.Contains("Element is no longer valid.", Assert.IsType<string>(failed["message"]));
        }
    }
}
