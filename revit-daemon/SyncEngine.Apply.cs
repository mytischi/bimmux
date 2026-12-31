using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;
using Autodesk.Revit.DB.Electrical;
using Autodesk.Revit.DB.Mechanical;
using Autodesk.Revit.DB.Plumbing;

namespace Bimmux.RevitDaemon
{
    internal static partial class SyncEngine
    {
        public static Dictionary<string, object> Apply(
            Document doc,
            Dictionary<string, object> ir,
            bool prune,
            bool fallbackTypes,
            bool applyAnnotations,
            bool applyColors,
            string baseDir,
            List<Dictionary<string, object>> warnings,
            ApplyProgressTracker progress = null,
            ApplyBatch batch = null,
            IList<string> onlyPatterns = null,
            IList<string> unmatchedIrOnlyPatterns = null,
            string sharedParamsPath = null,
            bool bisectOnRollback = false,
            string familyPolicy = NativeFamilyPolicyHelper.PolicyExisting,
            bool allowLossy = false,
            Dictionary<string, object> baselineIr = null,
            IList<string> explicitDeleteKeys = null,
            bool keepExistingLevels = false,
            bool keepGoing = false,
            ISet<string> preSkippedSyncKeys = null,
            IReadOnlyList<ApplyFailedElement> preRecordedFailures = null,
            int keepGoingReplayDepth = 0)
        {
            using (BimBuilder.EnterKeepExistingLevelsScope(keepExistingLevels))
            {
            int warningsCountAtEntry = warnings.Count;
            batch ??= new ApplyBatch(0, null);
            ValidateSchemaVersion(ir);
            string normalizedFamilyPolicy = NativeFamilyPolicyHelper.NormalizePolicyOrThrow(familyPolicy);
            var sharedParamFile = SharedParameterFile.LoadFromPath(sharedParamsPath);
            var elements = SortElementsTopologically(ExtractElements(ir));
            int famTotal = (ir.TryGetValue("family_definitions", out var fdRaw) && fdRaw is IList<object> fdList) ? fdList.Count : 0;
            progress?.SetTotals(famTotal, elements.Count);
            progress?.SetPhase("prepare");
            var sourceObj = JsonCodec.GetObject(ir, "source");
            var sourceId = JsonCodec.GetString(sourceObj, "id", "default") ?? "default";

            var ctx = new CoordContext(doc, ir);
            double applyUnitsToMm = ctx.ToFeet(1.0) * 304.8;
            var basePointInfoApply = PipeServer.ReadProjectBasePointInfo(doc);
            if (batch.NextIndex == 0)
            {
                var bpWarnApply = BuildBasePointShiftWarning(basePointInfoApply, ctx.OriginMode);
                if (bpWarnApply != null)
                    warnings.Add(bpWarnApply);
            }
            var tracked = ElementTracker.ScanTrackedElements(doc, warnings);
            if (batch.NextIndex == 0)
                ValidateOnlyPatternsAgainstTracked(unmatchedIrOnlyPatterns, tracked, sourceId);

            // ARC-249: Compute per-level elevation deltas and compensate dependent element offsets when --keep-existing-levels is active
            LevelCompensationResult levelCompensationApply = null;
            if (keepExistingLevels)
            {
                var revitElevMmByName = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase);
                var revitElevMmBySyncKey = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase);
                var monitoredByName = new Dictionary<string, bool>(StringComparer.OrdinalIgnoreCase);
                foreach (var lvl in new FilteredElementCollector(doc).OfClass(typeof(Level)).Cast<Level>())
                {
                    double elevMm = lvl.ProjectElevation * 304.8;
                    bool isMon = BimBuilder.IsMonitoredLevel(lvl, out _);
                    if (!string.IsNullOrEmpty(lvl.Name) && !revitElevMmByName.ContainsKey(lvl.Name))
                    {
                        revitElevMmByName[lvl.Name] = elevMm;
                        monitoredByName[lvl.Name] = isMon;
                    }
                }
                foreach (var kv in tracked)
                {
                    if (kv.Value?.Element is Level trLvl && trLvl.IsValidObject)
                        revitElevMmBySyncKey[kv.Key] = trLvl.ProjectElevation * 304.8;
                }
                var levelDeltasMm = BaselineDiffHelper.ComputeLevelDeltasMm(
                    elements,
                    revitElevMmByName,
                    revitElevMmBySyncKey,
                    monitoredByName,
                    applyUnitsToMm,
                    ctx.OriginFeet.Z * 304.8,
                    out var deltaInfos);
                levelCompensationApply = BaselineDiffHelper.CompensateLevelDeltas(
                    elements,
                    levelDeltasMm,
                    applyUnitsToMm,
                    deltaInfos);
                elements = levelCompensationApply.CompensatedElements;
            }

            // ARC-243: Optional baseline diff (4-tier matching, skip unchanged, protect omitted/lossy fields, gate deletions)
            BaselineDiffResult baselineDiff = null;
            if (baselineIr != null)
            {
                var baselineElements = ExtractElements(baselineIr);
                double baselineUnitsToMm = BaselineDiffHelper.UnitsToMm(JsonCodec.GetString(baselineIr, "units", "mm"));
                baselineDiff = BaselineDiffHelper.ComputeDiff(
                    elements,
                    baselineElements,
                    explicitDeleteKeys,
                    incomingUnitsToMm: applyUnitsToMm,
                    baselineUnitsToMm: baselineUnitsToMm,
                    applyAnnotations: applyAnnotations,
                    keepExistingLevels: keepExistingLevels);
                if (batch.NextIndex == 0)
                {
                    foreach (var bw in baselineDiff.Warnings)
                        warnings.Add(bw);
                }
            }

            var results = new List<object>();
            var seenKeys = new HashSet<string>(StringComparer.Ordinal);
            var seenElementIds = new HashSet<long>(batch.ProtectedElementIds);
            if (baselineDiff != null)
            {
                foreach (var unch in baselineDiff.Unchanged)
                {
                    var liveUnch = TryResolveBaselineRevitElement(doc, unch.BaselineUniqueId, unch.BaselineElementId, unch.SyncKey, tracked, unch.BaselineSyncKey);
                    if (liveUnch != null)
                    {
                        seenElementIds.Add(liveUnch.Id.Value);
                        batch.ProtectElementId(liveUnch.Id.Value);
                    }
                    else if (unch.BaselineElementId.HasValue && unch.BaselineElementId.Value > 0)
                    {
                        seenElementIds.Add(unch.BaselineElementId.Value);
                        batch.ProtectElementId(unch.BaselineElementId.Value);
                    }
                }
                foreach (var rem in baselineDiff.Removed)
                {
                    if (rem.WillDelete) continue;
                    var liveRem = TryResolveBaselineRevitElement(doc, rem.UniqueId, rem.ElementId, rem.SyncKey, tracked);
                    if (liveRem != null)
                    {
                        seenElementIds.Add(liveRem.Id.Value);
                        batch.ProtectElementId(liveRem.Id.Value);
                    }
                    else if (rem.ElementId.HasValue && rem.ElementId.Value > 0)
                    {
                        seenElementIds.Add(rem.ElementId.Value);
                        batch.ProtectElementId(rem.ElementId.Value);
                    }
                }
            }
            var mepCurveIds = new List<ElementId>();
            var mepEquipIds = new List<ElementId>();
            int mepFittingsCreated = 0;
            int created = 0, updated = 0, adopted = 0, recreated = 0, skipped = 0, deleted = 0, failed = 0;
            var failedElements = new List<ApplyFailedElement>();
            var failedSyncKeys = new HashSet<string>(batch.FailedSyncKeys, StringComparer.Ordinal);
            var failedLevelNames = new HashSet<string>(batch.FailedLevelNames, StringComparer.OrdinalIgnoreCase);
            var effectivePreSkipped = new HashSet<string>(StringComparer.Ordinal);
            if (preSkippedSyncKeys != null)
                effectivePreSkipped.UnionWith(preSkippedSyncKeys);
            var preRecordedByKey = new Dictionary<string, ApplyFailedElement>(StringComparer.Ordinal);
            foreach (var kv in batch.PendingSkippedFailures)
            {
                effectivePreSkipped.Add(kv.Key);
                preRecordedByKey[kv.Key] = kv.Value;
            }
            if (preRecordedFailures != null)
            {
                foreach (var pf in preRecordedFailures)
                {
                    if (pf != null && !string.IsNullOrEmpty(pf.SyncKey))
                    {
                        effectivePreSkipped.Add(pf.SyncKey);
                        if (!preRecordedByKey.ContainsKey(pf.SyncKey))
                            preRecordedByKey[pf.SyncKey] = pf;
                    }
                }
            }
            void RecordFailedItem(
                ApplyFailedElement failEl,
                Dictionary<string, object> workElForLvl,
                string source = "bim_builder",
                string hint = null,
                bool retryable = false,
                Dictionary<string, object> context = null)
            {
                failed++;
                ApplyKeepGoingHelper.AddOrUpdateFailedElement(failedElements, failEl);
                string lvlName = workElForLvl != null && string.Equals(failEl.Kind, "level", StringComparison.OrdinalIgnoreCase)
                    ? JsonCodec.GetString(workElForLvl, "name", string.Empty)
                    : null;
                if (!string.IsNullOrEmpty(failEl.SyncKey))
                    failedSyncKeys.Add(failEl.SyncKey);
                if (!string.IsNullOrWhiteSpace(lvlName))
                    failedLevelNames.Add(lvlName.Trim());
                batch.RecordFailedSyncKey(failEl.SyncKey, lvlName);
                warnings.Add(failEl.ToWarningDictionary(source, hint, retryable, context));
                results.Add(failEl.ToResultDictionary(hint, retryable, context));
            }
            var trackedUniqueIds = new HashSet<string>(
                tracked.Values.Where(v => !string.IsNullOrEmpty(v.UniqueId)).Select(v => v.UniqueId),
                StringComparer.Ordinal);
            var claimedBaselineUidsApply = new HashSet<string>(StringComparer.Ordinal);
            if (batch.NextIndex == 0)
            {
                var prescanElements = elements;
                if (baselineDiff != null)
                {
                    prescanElements = new List<Dictionary<string, object>>(elements.Count);
                    for (int i = 0; i < elements.Count; i++)
                    {
                        var bd = baselineDiff.GetForIncomingIndex(i);
                        prescanElements.Add(bd != null && bd.Status == BaselineDiffHelper.StatusChanged && bd.ProtectedElement != null
                            ? bd.ProtectedElement
                            : elements[i]);
                    }
                }
                PrescanAdoptedNativeKeys(doc, prescanElements, tracked, trackedUniqueIds, batch);
                if (baselineDiff != null)
                {
                    var prescanClaimedUids = new HashSet<string>(StringComparer.Ordinal);
                    foreach (var ch in baselineDiff.Changed)
                    {
                        if (string.IsNullOrEmpty(ch.SyncKey) || tracked.ContainsKey(ch.SyncKey))
                            continue;
                        var rekeyRec = TryResolveBaselineTrackedRecord(doc, ch, ch.Kind, tracked, prescanClaimedUids);
                        if (rekeyRec != null)
                        {
                            if (!string.IsNullOrEmpty(rekeyRec.UniqueId))
                                prescanClaimedUids.Add(rekeyRec.UniqueId);
                            if (ElementTracker.IsAdoptedNativeOwner(rekeyRec.OriginOwner))
                                batch.PreserveAdoptedNativeKey(ch.SyncKey);
                            continue;
                        }
                        var elIdRec = ch.ProtectedElement != null
                            ? TryAdoptByElementId(doc, ch.ProtectedElement, ch.SyncKey, ch.Kind, trackedUniqueIds)
                            : null;
                        if (elIdRec != null && ElementTracker.IsAdoptedNativeOwner(elIdRec.OriginOwner))
                            batch.PreserveAdoptedNativeKey(ch.SyncKey);
                    }
                }
            }

            var pass0Summary = new Dictionary<string, object>(StringComparer.Ordinal);
            Dictionary<string, object> projectInfoResult = null;
            Dictionary<string, object> drawingsApplyResult = null;
            List<object> sharedParamsCreatedList = null;
            var elementIdToSyncKey = new Dictionary<long, string>();
            foreach (var kv in tracked)
                elementIdToSyncKey[kv.Value.ElementId] = kv.Key;

            // Pre-write warning for Copy/Monitored levels and grids (IsMonitoringLinkElement)
            if (batch.NextIndex == 0)
                WarnOnMonitoredLevelsAndGrids(doc, elements, tracked, warnings);

            // ARC-244 Lossy Gate: refuse BEFORE any family precompilation or Revit write/transaction
            // if any targeted create/update/adopt element is marked lossy and allowLossy is false.
            if (batch.NextIndex == 0 && !allowLossy)
            {
                var preflightPairs = new List<(Dictionary<string, object> Element, string PlannedAction)>(elements.Count);
                double preflightDocUnitsToFeet = ctx.ToFeet(1.0);
                for (int preIdx = 0; preIdx < elements.Count; preIdx++)
                {
                    var el = elements[preIdx];
                    if (NativeFamilyPolicyHelper.TryExtractElementLossy(el) == null)
                        continue;
                    var preBdiff = baselineDiff?.GetForIncomingIndex(preIdx);
                    if (preBdiff != null && preBdiff.Status == BaselineDiffHelper.StatusUnchanged)
                    {
                        preflightPairs.Add((el, "noop"));
                        continue;
                    }
                    string sk = JsonCodec.GetString(el, "sync_key", string.Empty);
                    string kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).ToLowerInvariant();
                    var hashes = ElementTracker.ComputeHashes(el, includeAnnotationWriteParams: applyAnnotations);
                    tracked.TryGetValue(sk, out var existing);
                    bool hasLive = existing != null && existing.Element != null && IsElementAlive(doc, existing.Element);
                    string planned = (preBdiff != null && preBdiff.Status == BaselineDiffHelper.StatusChanged)
                        ? (preBdiff.ParamsOnly ? "updated_params_only" : "update")
                        : ClassifyTrackedAction(
                            hasLiveElement: hasLive,
                            storedHashEncoded: hasLive ? existing.ContentHash : null,
                            currentHashes: hashes,
                            applyAnnotations: applyAnnotations,
                            hasWriteParams: ElementTracker.HasWriteParameters(el),
                            colorsRequested: false);
                    if (planned == "noop" && hasLive &&
                        (BimBuilder.HasIncompleteOwnRailingType(doc, existing.Element) ||
                         BimBuilder.NeedsThicknessTypeRebind(doc, existing.Element, kind, el, fallbackTypes, preflightDocUnitsToFeet * 304.8)))
                    {
                        planned = "update";
                    }
                    if (planned == "noop" && hasLive && BimBuilder.NeedsIfcExportUpdate(doc, existing.Element, el))
                    {
                        planned = "updated_params_only";
                    }
                    preflightPairs.Add((el, planned));
                }
                var lossyErr = NativeFamilyPolicyHelper.EvaluateLossyGate(preflightPairs, allowLossy: false);
                if (lossyErr != null)
                    throw lossyErr;
            }

            Dictionary<string, BimBuilder.PrecompiledFamilyInfo> precompiledFamilies = null;
            int batchStartIndex = batch.NextIndex;
            int batchProcessedEnd = batchStartIndex;
            var batchSnapshot = batch.CreateReplaySnapshot();
            int warningsCountBeforeTx = warnings.Count;
            BimmuxException deferredRollbackForBisect = null;
            LastElementContext lastElementForBisect = null;

            using (var txContext = new BatchTransactionContext(
                doc,
                "bimmux apply (" + sourceId + ")",
                warnings,
                resolveSyncKeyByElementId: id => elementIdToSyncKey.TryGetValue(id, out var sk) ? sk : null,
                onEarlyCommit: (committedCount, groupCount) => progress?.RecordEarlyCommit(committedCount, groupCount)))
            {
                var buildCtx = new BimBuildContext(doc, ctx, fallbackTypes, baseDir, tracked, warnings, txContext, ir, sourceId, normalizedFamilyPolicy);
                buildCtx.RecreatedSyncKeys.UnionWith(batch.RecreatedSyncKeys);
                if (sharedParamFile != null)
                    buildCtx.SharedParams = new SharedParamSession(sharedParamFile, doc);
                if (applyColors)
                {
                    // Every part of a batched apply colors the view that was active in the first one.
                    buildCtx.PinnedColorViewId = batch.ColorViewId;
                    buildCtx.GetColorOverrideView();
                    batch.ColorViewId = buildCtx.ColorViewId;
                }

                // Pre-Pass 0: Compile any missing Tier-2 / Tier-3 .rfa families OUTSIDE any Transaction / TransactionGroup on doc.
                // Revit's Application.NewFamilyDocument triggers internal PostLoadDocument.cpp upgrade transactions that collide
                // with an open host Transaction/UndoMgr and cause 0xc0000005 if invoked while txContext is active.
                if (ir.ContainsKey("family_definitions"))
                {
                    progress?.SetPhase("precompile_families");
                    precompiledFamilies = BimBuilder.PrecompileFamilyDefinitionsOutsideTransaction(buildCtx, ir, batch);
                    progress?.SetFamiliesProcessed(precompiledFamilies?.Count ?? 0);
                    if (progress?.IsCancelRequested == true)
                    {
                        progress.MarkRolledBack();
                        throw new OperationCanceledException("Apply cancelled due to RPC timeout during family precompilation.");
                    }
                }

                // Compiled families stay in the .rfa cache, so the next call goes on from here.
                if (!batch.Complete)
                    return BuildApplyResult();

                txContext.Start();

                try
                {
                // IR v0.3 Pass 0: materials -> system_types (CompoundStructure) -> LoadFamily (Tier 1 / 2 / 3)
                if (ir.ContainsKey("materials") || ir.ContainsKey("system_types") || ir.ContainsKey("family_definitions"))
                {
                    progress?.SetPhase("pass0_definitions");
                    pass0Summary = BimBuilder.ApplyPass0Definitions(buildCtx, ir, sourceId, precompiledFamilies, batch);
                    if (progress?.IsCancelRequested == true)
                        throw new OperationCanceledException("Apply cancelled due to RPC timeout during Pass 0 definitions.");
                }

                if (batch.Complete && buildCtx.SharedParams != null)
                {
                    var sharedPlan = BimBuilder.PlanSharedParametersForIr(
                        doc,
                        ir,
                        elements,
                        buildCtx.SharedParams,
                        tracked,
                        applyAnnotations,
                        onlyPatterns,
                        buildCtx.FamilySymbols);
                    BimBuilder.ExecuteSharedParameterBindings(doc, buildCtx.SharedParams, sharedPlan, warnings);
                }

                if (batch.Complete && !batch.ProjectInfoDone)
                {
                    projectInfoResult = BimBuilder.ApplyProjectInfo(buildCtx, ir, onlyPatterns);
                    batch.ProjectInfoDone = true;
                }

                void RegisterResolvedBatchElement(Element liveEl, string key)
                {
                    if (liveEl == null || !IsElementAlive(doc, liveEl))
                        return;
                    long liveId = liveEl.Id.Value;
                    seenElementIds.Add(liveId);
                    batch.ProtectElementId(liveId);
                    if (!string.IsNullOrEmpty(key))
                    {
                        buildCtx.ElementsBySyncKey[key] = liveEl;
                        if (liveEl is Level lvl)
                        {
                            buildCtx.LevelsBySyncKey[key] = lvl;
                            if (!string.IsNullOrEmpty(lvl.Name))
                                buildCtx.LevelsByName[lvl.Name] = lvl;
                        }
                    }
                    if (liveEl is MEPCurve)
                        mepCurveIds.Add(liveEl.Id);
                    else if (liveEl is FamilyInstance fi && fi.MEPModel?.ConnectorManager != null)
                        mepEquipIds.Add(fi.Id);
                }

                double applyDocUnitsToFeet = ctx.ToFeet(1.0);
                progress?.SetPhase("elements");
                int processedIdx = 0;
                int resumeIndex = batch.NextIndex;
                foreach (var el in elements)
                {
                    if (!batch.Complete)
                        break;
                    if (processedIdx < resumeIndex)
                    {
                        // Finished by an earlier call: preserve host/level/MEP/prune identity across batch boundaries,
                        // including unchanged untracked baseline elements that were intentionally never stamped.
                        var doneKey = JsonCodec.GetString(el, "sync_key", string.Empty);
                        seenKeys.Add(doneKey);
                        Element liveDone = null;
                        if (tracked.TryGetValue(doneKey, out var done) && IsElementAlive(doc, done.Element))
                        {
                            liveDone = done.Element;
                            if (!string.IsNullOrEmpty(done.UniqueId))
                                claimedBaselineUidsApply.Add(done.UniqueId);
                        }
                        else if (baselineDiff != null)
                        {
                            var doneBdiff = baselineDiff.GetForIncomingIndex(processedIdx);
                            if (doneBdiff != null)
                            {
                                liveDone = TryResolveBaselineRevitElement(
                                    doc,
                                    doneBdiff.BaselineUniqueId,
                                    doneBdiff.BaselineElementId,
                                    doneKey,
                                    tracked,
                                    doneBdiff.BaselineSyncKey);
                                if (liveDone == null && doneBdiff.BaselineElementId.HasValue && doneBdiff.BaselineElementId.Value > 0)
                                {
                                    seenElementIds.Add(doneBdiff.BaselineElementId.Value);
                                    batch.ProtectElementId(doneBdiff.BaselineElementId.Value);
                                }
                            }
                        }
                        if (liveDone != null)
                        {
                            RegisterResolvedBatchElement(liveDone, doneKey);
                            if (!string.IsNullOrEmpty(liveDone.UniqueId))
                                claimedBaselineUidsApply.Add(liveDone.UniqueId);
                        }
                        processedIdx++;
                        continue;
                    }
                    if (batch.ShouldStop(processedIdx - resumeIndex))
                    {
                        batch.StopAt("elements");
                        break;
                    }
                    if (progress?.IsCancelRequested == true)
                        throw new OperationCanceledException($"Apply cancelled due to RPC timeout after {processedIdx}/{elements.Count} elements.");
                    int currentElementIndex = processedIdx;
                    processedIdx++;
                    batchProcessedEnd = processedIdx;
                    batch.AdvanceTo(processedIdx);
                    progress?.SetElementsProcessed(processedIdx);
                    var bdiff = baselineDiff?.GetForIncomingIndex(currentElementIndex);
                    var workEl = (bdiff != null && bdiff.Status == BaselineDiffHelper.StatusChanged && bdiff.ProtectedElement != null)
                        ? bdiff.ProtectedElement
                        : el;
                    var syncKey = JsonCodec.GetString(workEl, "sync_key", string.Empty);
                    var kind = (JsonCodec.GetString(workEl, "kind", string.Empty) ?? string.Empty).ToLowerInvariant();
                    txContext.SetCurrentElement(syncKey, kind, currentElementIndex, elements.Count);
                    seenKeys.Add(syncKey);

                    if (effectivePreSkipped.Count > 0 && !string.IsNullOrEmpty(syncKey) && effectivePreSkipped.Contains(syncKey))
                    {
                        var preFail = preRecordedByKey.TryGetValue(syncKey, out var pf)
                            ? pf
                            : new ApplyFailedElement { SyncKey = syncKey, Kind = kind, Code = "REVIT_TRANSACTION_ROLLED_BACK", Message = "Skipped after commit-time rollback." };
                        RecordFailedItem(preFail, workEl, source: "keep_going_replay");
                        continue;
                    }
                    if (ApplyKeepGoingHelper.TryFindFailedDependency(workEl, failedSyncKeys, failedLevelNames, out var failedHostKey))
                    {
                        RecordFailedItem(ApplyKeepGoingHelper.BuildHostFailedElement(syncKey, kind, failedHostKey), workEl, source: "sync_engine");
                        continue;
                    }
                    if (!keepGoing && failedElements.Count > 0 && string.Equals(kind, "stair", StringComparison.OrdinalIgnoreCase))
                        continue;

                    // ARC-243: Unchanged baseline elements MUST NOT be touched, modified, or stamped in Revit
                    if (bdiff != null && bdiff.Status == BaselineDiffHelper.StatusUnchanged)
                    {
                        var liveUnch = TryResolveBaselineRevitElement(doc, bdiff.BaselineUniqueId, bdiff.BaselineElementId, syncKey, tracked, bdiff.BaselineSyncKey);
                        if (liveUnch != null)
                        {
                            RegisterResolvedBatchElement(liveUnch, syncKey);
                            if (!string.IsNullOrEmpty(liveUnch.UniqueId))
                                claimedBaselineUidsApply.Add(liveUnch.UniqueId);
                        }
                        else if (bdiff.BaselineElementId.HasValue && bdiff.BaselineElementId.Value > 0)
                        {
                            seenElementIds.Add(bdiff.BaselineElementId.Value);
                            batch.ProtectElementId(bdiff.BaselineElementId.Value);
                        }
                        skipped++;
                        var unchRes = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = syncKey,
                            ["kind"] = kind,
                            ["action"] = "noop",
                            ["baseline_status"] = BaselineDiffHelper.StatusUnchanged,
                            ["element_id"] = liveUnch != null ? liveUnch.Id.Value : bdiff.BaselineElementId,
                            ["unique_id"] = liveUnch?.UniqueId ?? bdiff.BaselineUniqueId ?? string.Empty
                        };
                        if (!string.IsNullOrEmpty(bdiff.MatchedBy))
                            unchRes["matched_by"] = bdiff.MatchedBy;
                        results.Add(unchRes);
                        continue;
                    }

                    var hashes = ElementTracker.ComputeHashes(workEl, includeAnnotationWriteParams: applyAnnotations);

                    tracked.TryGetValue(syncKey, out var existing);
                    if (existing != null && !string.IsNullOrEmpty(existing.UniqueId))
                        claimedBaselineUidsApply.Add(existing.UniqueId);
                    bool adoptedThisElement = false;
                    if (existing == null)
                    {
                        var rekeyedTracked = (bdiff != null && bdiff.Status == BaselineDiffHelper.StatusChanged)
                            ? TryResolveBaselineTrackedRecord(doc, bdiff, kind, tracked, claimedBaselineUidsApply)
                            : null;
                        if (rekeyedTracked != null)
                        {
                            existing = rekeyedTracked;
                            if (!string.IsNullOrEmpty(rekeyedTracked.SyncKey))
                                seenKeys.Add(rekeyedTracked.SyncKey);
                            if (!string.IsNullOrEmpty(rekeyedTracked.UniqueId))
                                claimedBaselineUidsApply.Add(rekeyedTracked.UniqueId);
                            seenElementIds.Add(rekeyedTracked.ElementId);
                            batch.ProtectElementId(rekeyedTracked.ElementId);
                            tracked[syncKey] = rekeyedTracked;
                            buildCtx.ElementsBySyncKey[syncKey] = rekeyedTracked.Element;
                            elementIdToSyncKey[rekeyedTracked.ElementId] = syncKey;
                            txContext.RegisterCreatedElement(rekeyedTracked.ElementId, syncKey);
                        }
                    }
                    if (existing == null)
                    {
                        var adoptedRec = TryAdoptByUniqueId(doc, workEl, syncKey, kind, tracked, trackedUniqueIds)
                            ?? TryAdoptByElementId(doc, workEl, syncKey, kind, trackedUniqueIds);
                        if (adoptedRec != null)
                        {
                            existing = adoptedRec;
                            adoptedThisElement = true;
                            tracked[syncKey] = adoptedRec;
                            trackedUniqueIds.Add(adoptedRec.UniqueId);
                            if (!string.IsNullOrEmpty(adoptedRec.UniqueId))
                                claimedBaselineUidsApply.Add(adoptedRec.UniqueId);
                            buildCtx.ElementsBySyncKey[syncKey] = adoptedRec.Element;
                            elementIdToSyncKey[adoptedRec.ElementId] = syncKey;
                            txContext.RegisterCreatedElement(adoptedRec.ElementId, syncKey);
                        }
                    }
                    string invalidatedPriorOwner = null;
                    if (existing != null && !IsElementAlive(doc, existing.Element))
                    {
                        // Element was cascade-deleted earlier in this apply batch (e.g. its host wall was recreated).
                        // Preserve its prior ownership before clearing existing so recreated adopted_native elements
                        // are never downgraded to bimmux_created.
                        invalidatedPriorOwner = existing.OriginOwner;
                        if (ElementTracker.IsAdoptedNativeOwner(invalidatedPriorOwner))
                            batch.PreserveAdoptedNativeKey(syncKey);
                        buildCtx.RecreatedSyncKeys.Add(syncKey);
                        batch.RecordRecreatedSyncKey(syncKey);
                        warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "sync_engine",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["kind"] = kind,
                            ["message"] = "Previously tracked element was invalidated earlier in this batch (e.g. host recreated); recreating element."
                        });
                        buildCtx.ElementsBySyncKey.Remove(syncKey);
                        existing = null;
                    }

                    var winningColor = applyColors ? BimBuilder.ResolveWinningAnnotationColor(workEl) : null;
                    bool colorsRequested = winningColor != null &&
                        BimBuilder.NeedsAnnotationColor(buildCtx, existing?.Element, winningColor.Value);
                    bool hasWriteParams = ElementTracker.HasWriteParameters(workEl);
                    string plannedAction;
                    if (bdiff != null && bdiff.Status == BaselineDiffHelper.StatusChanged && existing?.Element != null)
                    {
                        plannedAction = bdiff.ParamsOnly ? "updated_params_only" : "upsert";
                    }
                    else
                    {
                        plannedAction = ClassifyTrackedAction(
                            hasLiveElement: existing != null && existing.Element != null,
                            storedHashEncoded: existing?.ContentHash,
                            currentHashes: hashes,
                            applyAnnotations: applyAnnotations,
                            hasWriteParams: hasWriteParams,
                            colorsRequested: colorsRequested);
                    }

                    if (plannedAction == "noop" &&
                        existing?.Element != null &&
                        (BimBuilder.NeedsRailingTypeRebind(buildCtx, existing.Element, workEl) ||
                         BimBuilder.NeedsThicknessTypeRebind(
                             doc, existing.Element, kind, workEl, buildCtx.FallbackTypes, applyDocUnitsToFeet * 304.8)))
                    {
                        plannedAction = "update";
                    }

                    // extensions.ifc is excluded from canonical content_hash, so detect changes against
                    // live Revit IFC_EXPORT_ELEMENT_AS / IFC_EXPORT_ELEMENT_TYPE_AS on otherwise-noop updates.
                    // Also trigger metadata-only update when --shared-params supplies missing/empty parameters.
                    if (plannedAction == "noop" &&
                        existing?.Element != null &&
                        (BimBuilder.NeedsIfcExportUpdate(doc, existing.Element, workEl) ||
                         BimBuilder.NeedsSharedParamMetadataUpdate(doc, existing.Element, workEl, applyAnnotations, buildCtx.SharedParams, buildCtx.SharedParams?.LastPlan, applyDocUnitsToFeet, buildCtx.CurtainInsertCellsByWall)))
                    {
                        plannedAction = "updated_params_only";
                    }

                    // Case A — True No-Op
                    if (plannedAction == "noop")
                    {
                        seenElementIds.Add(existing.ElementId);
                        batch.ProtectElementId(existing.ElementId);
                        if (winningColor != null)
                            buildCtx.ColoredElementIds.Add(existing.ElementId);
                        if (existing.Element is MEPCurve)
                            mepCurveIds.Add(existing.Element.Id);
                        else if (existing.Element is FamilyInstance noopFi && noopFi.MEPModel?.ConnectorManager != null)
                            mepEquipIds.Add(noopFi.Id);
                        skipped++;
                        results.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = syncKey,
                            ["kind"] = kind,
                            ["action"] = "noop",
                            ["element_id"] = existing.ElementId,
                            ["unique_id"] = existing.UniqueId
                        });
                        continue;
                    }

                    try
                    {
                        // Case B — Params / Annotations / Colors Only In-Place Update (NO Geometry Rebuild!)
                        if (plannedAction == "updated_params_only")
                        {
                            txContext.BeginElement();
                            BimBuilder.ApplyParametersAndAnnotations(buildCtx, existing.Element, workEl, applyAnnotations, applyColors);
                            ElementTracker.Write(existing.Element, syncKey, sourceId, hashes.Encoded, existing.OriginOwner);
                            txContext.EndElement(keep: true);
                            existing.ContentHash = hashes.Encoded;
                            seenElementIds.Add(existing.ElementId);
                            batch.ProtectElementId(existing.ElementId);
                            if (existing.Element is MEPCurve)
                                mepCurveIds.Add(existing.Element.Id);
                            txContext.RecordElementMutated();
                            updated++;

                            var paramsRes = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["sync_key"] = syncKey,
                                ["kind"] = kind,
                                ["action"] = "updated_params_only",
                                ["element_id"] = existing.ElementId,
                                ["unique_id"] = existing.UniqueId,
                                ["used_mesh_fallback"] = false
                            };
                            if (bdiff != null)
                            {
                                paramsRes["baseline_status"] = bdiff.Status;
                                if (!string.IsNullOrEmpty(bdiff.MatchedBy))
                                    paramsRes["matched_by"] = bdiff.MatchedBy;
                                if (bdiff.ChangedFields.Count > 0)
                                    paramsRes["changed_fields"] = bdiff.ChangedFields.Cast<object>().ToList();
                                if (bdiff.ProtectedFields.Count > 0)
                                    paramsRes["protected_fields"] = bdiff.ProtectedFields.Cast<object>().ToList();
                            }
                            results.Add(paramsRes);
                            continue;
                        }

                        // Case C — Create or Full Upsert (including SketchEditScope in-place updates & UniqueId adoption)
                        txContext.BeginElement();
                        var itemRes = BimBuilder.Upsert(buildCtx, workEl, existing, applyAnnotations, applyColors);
                        // Register ElementId -> sync_key BEFORE Regenerate/Commit so any Revit failure raised
                        // during regeneration or rollback can resolve sync_key before elements are invalidated.
                        if (itemRes?.Element != null)
                        {
                            long eid = itemRes.Element.Id.Value;
                            elementIdToSyncKey[eid] = syncKey;
                            txContext.RegisterCreatedElement(eid, syncKey);
                            seenElementIds.Add(eid);
                            batch.ProtectElementId(eid);
                            buildCtx.ElementsBySyncKey[syncKey] = itemRes.Element;
                        }
                        // Revit reports an impossible wall or slab only when it regenerates: do it here, while the
                        // failure can still be tied to this element and undone alone.
                        doc.Regenerate();
                        if (existing != null && existing.ElementId > 0)
                        {
                            seenElementIds.Add(existing.ElementId);
                            batch.ProtectElementId(existing.ElementId);
                        }
                        bool wasRecreated = string.Equals(itemRes.Action, "recreated", StringComparison.OrdinalIgnoreCase)
                            || (existing != null && itemRes?.Element != null && itemRes.Element.Id.Value != existing.ElementId)
                            || invalidatedPriorOwner != null;
                        if (wasRecreated)
                        {
                            buildCtx.RecreatedSyncKeys.Add(syncKey);
                            batch.RecordRecreatedSyncKey(syncKey);
                        }
                        bool preservedAdoptedNative = batch.PreservedAdoptedNativeKeys.Contains(syncKey);
                        bool hadPriorTrack = (existing != null && !adoptedThisElement)
                            || invalidatedPriorOwner != null
                            || ElementTracker.TryRead(itemRes.Element) != null;
                        string priorOwner = ResolvePriorOriginOwnerForElement(
                            liveElementOwner: existing?.OriginOwner,
                            invalidatedTrackedOwner: invalidatedPriorOwner,
                            preservedInBatchAsAdoptedNative: preservedAdoptedNative,
                            targetElementStoredOwner: ElementTracker.TryReadOriginOwner(itemRes.Element));
                        string effectiveOwner = ElementTracker.DetermineOriginOwnerForWrite(
                            priorOwner,
                            adoptedThisElement,
                            hadPriorTrack,
                            itemRes.Action);
                        ElementTracker.Write(itemRes.Element, syncKey, sourceId, hashes.Encoded, effectiveOwner);
                        txContext.EndElement(keep: true);
                        txContext.RecordElementMutated();

                        if (itemRes?.Element != null)
                        {
                            tracked[syncKey] = new TrackRecord
                            {
                                SyncKey = syncKey,
                                SourceId = sourceId,
                                ContentHash = hashes.Encoded,
                                OriginOwner = effectiveOwner,
                                ElementId = itemRes.Element.Id.Value,
                                UniqueId = itemRes.Element.UniqueId ?? string.Empty,
                                IsViewOrViewSpecific = itemRes.Element is View || itemRes.Element is Viewport || itemRes.Element.ViewSpecific,
                                Element = itemRes.Element
                            };
                        }

                        if (IsMepKind(kind))
                        {
                            batch.MepMutated = true;
                            if (itemRes.Element is MEPCurve)
                                mepCurveIds.Add(itemRes.Element.Id);
                        }
                        if (itemRes.Element is FamilyInstance placedFi && placedFi.MEPModel?.ConnectorManager != null)
                        {
                            batch.MepMutated = true;
                            mepEquipIds.Add(placedFi.Id);
                        }

                        string reportedAction = adoptedThisElement && itemRes.Action == "updated_in_place"
                            ? "adopted"
                            : itemRes.Action;
                        if (reportedAction == "adopted") adopted++;
                        else if (reportedAction == "created") created++;
                        else if (reportedAction == "updated_in_place") updated++;
                        else if (reportedAction == "recreated") recreated++;

                        var appliedItemDict = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = syncKey,
                            ["kind"] = kind,
                            ["action"] = reportedAction,
                            ["element_id"] = itemRes.Element.Id.Value,
                            ["unique_id"] = itemRes.Element.UniqueId,
                            ["used_mesh_fallback"] = itemRes.UsedMeshFallback
                        };
                        if (bdiff != null)
                        {
                            appliedItemDict["baseline_status"] = bdiff.Status;
                            if (!string.IsNullOrEmpty(bdiff.MatchedBy))
                                appliedItemDict["matched_by"] = bdiff.MatchedBy;
                            if (bdiff.ChangedFields.Count > 0)
                                appliedItemDict["changed_fields"] = bdiff.ChangedFields.Cast<object>().ToList();
                            if (bdiff.ProtectedFields.Count > 0)
                                appliedItemDict["protected_fields"] = bdiff.ProtectedFields.Cast<object>().ToList();
                        }
                        results.Add(appliedItemDict);
                    }
                    catch (Exception ex) when (ApplyKeepGoingHelper.IsTransactionRollbackException(ex))
                    {
                        throw;
                    }
                    catch (Exception ex)
                    {
                        if (txContext.EndElement(keep: false))
                            buildCtx.ForgetUndoneElements();
                        var be = BimmuxException.Classify(ex, syncKey);
                        RecordFailedItem(
                            new ApplyFailedElement { SyncKey = syncKey, Kind = kind, Code = be.ErrorCode, Message = be.Message },
                            workEl,
                            hint: be.Hint,
                            retryable: be.Retryable,
                            context: be.Context);
                    }
                }

                // Default atomic mode: never commit partial changes when any element failed.
                if (!keepGoing && failedElements.Count > 0)
                {
                    throw ApplyKeepGoingHelper.BuildAtomicRollbackException(
                        failedElements,
                        elements.Count,
                        created + updated + adopted + recreated);
                }

                // ARC-243: Explicit opt-in baseline deletions (--delete-keys). Removed baseline elements
                // NOT listed in --delete-keys are never deleted.
                if (batch.Complete && baselineDiff != null)
                {
                    foreach (var rem in baselineDiff.Removed)
                    {
                        if (!rem.WillDelete)
                            continue;
                        try
                        {
                            var doomed = TryResolveBaselineRevitElement(doc, rem.UniqueId, rem.ElementId, rem.SyncKey, tracked);
                            if (doomed != null)
                            {
                                long doomedId = doomed.Id.Value;
                                if (doomed is Area)
                                    BimBuilder.DeleteOwnedAreaBoundaryLines(doc, rem.SyncKey);
                                var deletedHostWall = (doomed as FamilyInstance)?.Host as Wall;
                                if (BimBuilder.RemoveCurtainInsertOrDelete(doc, doomed) &&
                                    deletedHostWall != null &&
                                    deletedHostWall.IsValidObject)
                                {
                                    buildCtx.CurtainWallsNeedingPartParamRefresh.Add(deletedHostWall.Id.Value);
                                }
                                // Mark explicitly deleted element as handled so --prune never double-deletes it
                                // or emits a false PRUNE_SKIPPED_ADOPTED_NATIVE warning.
                                if (!string.IsNullOrEmpty(rem.SyncKey))
                                {
                                    seenKeys.Add(rem.SyncKey);
                                    tracked.Remove(rem.SyncKey);
                                }
                                seenElementIds.Add(doomedId);
                                foreach (var staleKey in tracked.Where(kv => kv.Value != null && kv.Value.ElementId == doomedId).Select(kv => kv.Key).ToList())
                                {
                                    seenKeys.Add(staleKey);
                                    tracked.Remove(staleKey);
                                }
                                deleted++;
                                results.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["sync_key"] = rem.SyncKey,
                                    ["kind"] = rem.Kind,
                                    ["action"] = "deleted",
                                    ["baseline_status"] = BaselineDiffHelper.StatusRemoved,
                                    ["explicit_delete"] = true,
                                    ["element_id"] = doomedId
                                });
                            }
                        }
                        catch (Exception ex)
                        {
                            warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "baseline_delete",
                                ["severity"] = "warning",
                                ["sync_key"] = rem.SyncKey,
                                ["message"] = "Failed deleting explicitly authorized baseline element: " + ex.Message
                            });
                        }
                    }
                }

                if (batch.Complete && prune && !string.IsNullOrEmpty(sourceId))
                {
                    var toDelete = new List<TrackRecord>();
                    foreach (var kv in tracked)
                    {
                        if (IsPrunable(kv.Key, kv.Value.SourceId, sourceId, seenKeys, onlyPatterns, kv.Value.ElementId, seenElementIds, kv.Value.OriginOwner, kv.Value.IsViewOrViewSpecific))
                        {
                            toDelete.Add(kv.Value);
                        }
                        else if (IsPruneSkippedAdoptedNative(kv.Key, kv.Value.SourceId, sourceId, seenKeys, onlyPatterns, kv.Value.ElementId, seenElementIds, kv.Value.OriginOwner, kv.Value.IsViewOrViewSpecific))
                        {
                            warnings.Add(BuildPruneSkippedAdoptedNativeWarning(
                                kv.Key,
                                kv.Value.ElementId,
                                kv.Value.Element?.Category?.Name ?? "tracked"));
                        }
                    }

                    foreach (var rec in toDelete)
                    {
                        try
                        {
                            var doomed = doc.GetElement(new ElementId(rec.ElementId));
                            if (doomed != null)
                            {
                                if (doomed is Area)
                                    BimBuilder.DeleteOwnedAreaBoundaryLines(doc, rec.SyncKey);
                                var prunedHostWall = (doomed as FamilyInstance)?.Host as Wall;
                                if (BimBuilder.RemoveCurtainInsertOrDelete(doc, doomed) &&
                                    prunedHostWall != null &&
                                    prunedHostWall.IsValidObject)
                                {
                                    buildCtx.CurtainWallsNeedingPartParamRefresh.Add(prunedHostWall.Id.Value);
                                }
                                deleted++;
                                results.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["sync_key"] = rec.SyncKey,
                                    ["action"] = "deleted",
                                    ["element_id"] = rec.ElementId
                                });
                            }
                        }
                        catch (Exception ex)
                        {
                            warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "prune",
                                ["severity"] = "warning",
                                ["sync_key"] = rec.SyncKey,
                                ["message"] = "Failed deleting pruned element: " + ex.Message
                            });
                        }
                    }
                }

                // Refresh curtain panel parameters on any wall whose cell insert moved or was pruned.
                // Every part does it for its own inserts: the next part starts with a new build context.
                if (buildCtx.CurtainWallsNeedingPartParamRefresh.Count > 0)
                {
                    doc.Regenerate();
                    foreach (var el in elements)
                    {
                        if (!string.Equals(JsonCodec.GetString(el, "kind"), "wall", StringComparison.OrdinalIgnoreCase))
                            continue;
                        string sk = JsonCodec.GetString(el, "sync_key", string.Empty);
                        if (string.IsNullOrEmpty(sk))
                            continue;
                        if (buildCtx.ElementsBySyncKey.TryGetValue(sk, out var wElem) &&
                            wElem is Wall cw &&
                            cw.IsValidObject &&
                            buildCtx.CurtainWallsNeedingPartParamRefresh.Contains(cw.Id.Value))
                        {
                            BimBuilder.ApplyCurtainPartParameters(buildCtx, cw, el, sk);
                        }
                    }
                    buildCtx.CurtainWallsNeedingPartParamRefresh.Clear();
                }

                // Clean up any unclaimed auto-created stair side railings left over from single-side stair railing creation
                if (batch.Complete && buildCtx.PendingStairSideRailings.Count > 0)
                {
                    foreach (var kv in buildCtx.PendingStairSideRailings)
                    {
                        foreach (var pending in kv.Value)
                        {
                            try
                            {
                                if (pending.Id != null && pending.Id != ElementId.InvalidElementId)
                                {
                                    var rElem = doc.GetElement(pending.Id);
                                    if (rElem != null && rElem.IsValidObject && ElementTracker.TryRead(rElem) == null)
                                        doc.Delete(pending.Id);
                                }
                            }
                            catch (Exception ex)
                            {
                                warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["source"] = "railing_cleanup",
                                    ["severity"] = "warning",
                                    ["message"] = $"Failed deleting unclaimed auto-created stair railing {pending.Id?.Value}: {ex.Message}"
                                });
                            }
                        }
                    }
                    buildCtx.PendingStairSideRailings.Clear();
                }

                // Auto-connect MEP graph elbows/tees + equipment connectors once per apply
                if (batch.Complete && batch.MepMutated)
                {
                    if (mepCurveIds.Count >= 2)
                    {
                        mepFittingsCreated += BimBuilder.ConnectMepGraph(
                            doc,
                            mepCurveIds,
                            MepTopologyMatcher.DefaultToleranceMm,
                            warnings);
                    }
                    if (mepCurveIds.Count >= 1 && mepEquipIds.Count >= 1)
                    {
                        mepFittingsCreated += BimBuilder.ConnectMepCurvesToEquipment(
                            doc,
                            mepCurveIds,
                            mepEquipIds,
                            MepTopologyMatcher.DefaultToleranceMm,
                            warnings);
                    }
                }

                if (applyColors)
                {
                    BimBuilder.FinishAnnotationColors(
                        buildCtx, sourceId, elements, seenKeys, onlyPatterns, elementIdToSyncKey, lastPart: batch.Complete);
                }

                // IR v0.4 Drawings pass: annotation_types -> Regenerate -> views -> items -> drawing prune
                if (batch.Complete && (ir.ContainsKey("drawings") || ir.ContainsKey("annotation_types")))
                {
                    progress?.SetPhase("drawings");
                    drawingsApplyResult = ApplyDrawings(
                        buildCtx, ir, sourceId, prune, onlyPatterns, tracked, seenKeys, warnings);
                }

                buildCtx.ParamWarnings.FlushTo(warnings, buildCtx.SharedParamsProvided);
                buildCtx.UnmatchedCurtainPanelTypes.FlushTo(warnings);

                if (buildCtx.SharedParams != null && buildCtx.SharedParams.ExecutedBindings.Count > 0)
                {
                    var mergedByName = new Dictionary<string, PlannedParamBinding>(StringComparer.OrdinalIgnoreCase);
                    foreach (var exec in buildCtx.SharedParams.ExecutedBindings)
                    {
                        if (!mergedByName.TryGetValue(exec.Name, out var acc))
                        {
                            acc = new PlannedParamBinding
                            {
                                Name = exec.Name,
                                Guid = exec.Guid,
                                DataType = exec.DataType,
                                IsInstance = exec.IsInstance,
                                AlreadyBoundInDoc = exec.AlreadyBoundInDoc,
                                ReuseExistingDocDefinition = exec.ReuseExistingDocDefinition
                            };
                            acc.CategoriesToAdd.AddRange(exec.CategoriesToAdd);
                            mergedByName[exec.Name] = acc;
                        }
                        else
                        {
                            foreach (var c in exec.CategoriesToAdd)
                            {
                                if (!acc.CategoriesToAdd.Contains(c, StringComparer.OrdinalIgnoreCase))
                                    acc.CategoriesToAdd.Add(c);
                            }
                            acc.CategoriesToAdd.Sort(StringComparer.OrdinalIgnoreCase);
                        }
                    }
                    sharedParamsCreatedList = mergedByName.Values
                        .OrderBy(a => a.Name, StringComparer.OrdinalIgnoreCase)
                        .Select(a => (object)a.ToResultDict(forApply: true))
                        .ToList();
                }

                progress?.SetPhase("committing");
                txContext.Complete();
                progress?.MarkCommitted(created + updated + adopted + recreated);
                }
                catch (Exception ex)
                {
                    var partialEx = RecordApplyFailure(ex, progress, txContext.CommitTracker, warnings);
                    if (partialEx != null)
                        throw partialEx;

                    if (!txContext.HasCommittedBeforeCurrentGroup &&
                        ex is BimmuxException rollbackEx &&
                        string.Equals(rollbackEx.ErrorCode, "REVIT_TRANSACTION_ROLLED_BACK", StringComparison.Ordinal))
                    {
                        deferredRollbackForBisect = rollbackEx;
                        lastElementForBisect = txContext.LastElement;
                    }
                    else
                    {
                        throw;
                    }
                }
            }

            if (deferredRollbackForBisect != null)
            {
                bool canBisect = batchProcessedEnd > batchStartIndex;
                var bisectExcluded = ApplyKeepGoingHelper.UnionKeys(failedSyncKeys, effectivePreSkipped);
                BisectReport bisectReport = null;
                if (keepGoing && canBisect && keepGoingReplayDepth < ApplyKeepGoingHelper.MaxReplayRounds)
                {
                    bisectReport = RunRollbackBisectionReport(
                        doc, ir, ctx, elements, batchStartIndex, batchProcessedEnd,
                        sourceId, fallbackTypes, applyAnnotations, applyColors, baseDir,
                        sharedParamFile, onlyPatterns, precompiledFamilies,
                        deferredRollbackForBisect, progress, normalizedFamilyPolicy, bisectExcluded);
                    var replayPlan = ApplyKeepGoingHelper.BuildKeepGoingReplayPlan(
                        elements, batchStartIndex, batchProcessedEnd, effectivePreSkipped,
                        failedElements, bisectReport, deferredRollbackForBisect.Context);
                    if (replayPlan.NewCulpritsFound)
                    {
                        if (ApplyKeepGoingHelper.CanShortCircuitAllFailedSlice(replayPlan.CleanElementCount, batch.Enabled, batchProcessedEnd, elements.Count))
                        {
                            if (warnings.Count > warningsCountBeforeTx)
                                warnings.RemoveRange(warningsCountBeforeTx, warnings.Count - warningsCountBeforeTx);
                            results.Clear();
                            failedElements.Clear();
                            created = updated = adopted = recreated = deleted = skipped = failed = 0;
                            batchSnapshot.ApplyAllFailedReplayPlan(replayPlan, batchProcessedEnd, elements.Count);
                            failedLevelNames.UnionWith(replayPlan.AllFailedLevelNames);
                            batch = batchSnapshot;
                            foreach (var fe in replayPlan.AllFailedElements)
                                RecordFailedItem(fe, null, source: "keep_going_replay");
                            return BuildApplyResult();
                        }
                        if (warnings.Count > warningsCountAtEntry)
                            warnings.RemoveRange(warningsCountAtEntry, warnings.Count - warningsCountAtEntry);
                        var replayBatch = batchSnapshot.PrepareForReplay(replayPlan.AllFailedElements);
                        return Apply(
                            doc, ir, prune, fallbackTypes, applyAnnotations, applyColors, baseDir,
                            warnings, progress, replayBatch, onlyPatterns, unmatchedIrOnlyPatterns,
                            sharedParamsPath, bisectOnRollback, familyPolicy, allowLossy, baselineIr,
                            explicitDeleteKeys, keepExistingLevels, keepGoing: true,
                            preSkippedSyncKeys: replayPlan.AllSkipSyncKeys,
                            preRecordedFailures: replayPlan.AllFailedElements,
                            keepGoingReplayDepth: keepGoingReplayDepth + 1);
                    }
                }
                bool shouldBisectAtomic = canBisect && bisectReport == null &&
                    (bisectOnRollback || !ApplyKeepGoingHelper.HasResolvedFailureSyncKeys(deferredRollbackForBisect.Context));
                if (shouldBisectAtomic)
                {
                    bisectReport = RunRollbackBisectionReport(
                        doc, ir, ctx, elements, batchStartIndex, batchProcessedEnd,
                        sourceId, fallbackTypes, applyAnnotations, applyColors, baseDir,
                        sharedParamFile, onlyPatterns, precompiledFamilies,
                        deferredRollbackForBisect, progress, normalizedFamilyPolicy, bisectExcluded);
                }
                var enrichedRollback = bisectReport != null
                    ? BuildRollbackExceptionFromReport(deferredRollbackForBisect, bisectReport, lastElementForBisect)
                    : deferredRollbackForBisect;
                throw ApplyKeepGoingHelper.EnrichRollbackExceptionWithFailedElements(
                    enrichedRollback, elements, failedElements, lastElementForBisect);
            }

            return BuildApplyResult();

            Dictionary<string, object> BuildApplyResult()
            {
            var applyRes = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["document"] = doc.Title ?? string.Empty,
                ["source_id"] = sourceId,
                ["origin"] = ctx.OriginMode,
                ["keep_existing_levels"] = keepExistingLevels,
                ["keep_going"] = keepGoing,
                ["partial_success"] = ApplyKeepGoingHelper.ComputePartialSuccess(created, updated, adopted, recreated, failed),
                ["failed_elements"] = ApplyKeepGoingHelper.BuildFailedElementsPayload(failedElements),
                ["summary"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["created"] = created,
                    ["updated"] = updated,
                    ["adopted"] = adopted,
                    ["recreated"] = recreated,
                    ["deleted"] = deleted,
                    ["skipped"] = skipped,
                    ["noop"] = skipped,
                    ["failed"] = failed,
                    ["mep_fittings_created"] = mepFittingsCreated,
                    ["total"] = elements.Count
                },
                ["results"] = results
            };
            if (baselineDiff != null)
                applyRes["baseline_diff"] = baselineDiff.ToDictionary();
            if (levelCompensationApply != null)
                applyRes["kept_levels"] = levelCompensationApply.ToSummaryDictionary();
            if (sharedParamsCreatedList != null && sharedParamsCreatedList.Count > 0)
                applyRes["shared_params_created"] = sharedParamsCreatedList;
            if (projectInfoResult != null)
                applyRes["project_info"] = projectInfoResult;
            if (basePointInfoApply != null)
                applyRes["project_base_point"] = basePointInfoApply;
            if (pass0Summary.Count > 0)
                applyRes["pass0"] = pass0Summary;
            if (drawingsApplyResult != null)
                applyRes["drawings"] = drawingsApplyResult;
            if (batch.Enabled)
                applyRes["batch"] = batch.ToResult(elements.Count);
            return applyRes;
            }
            }
        }

        private static BisectReport RunRollbackBisectionReport(
            Document doc,
            Dictionary<string, object> ir,
            CoordContext coordCtx,
            List<Dictionary<string, object>> elements,
            int batchStartIndex,
            int batchProcessedEnd,
            string sourceId,
            bool fallbackTypes,
            bool applyAnnotations,
            bool applyColors,
            string baseDir,
            SharedParameterFile sharedParamFile,
            IList<string> onlyPatterns,
            Dictionary<string, BimBuilder.PrecompiledFamilyInfo> precompiledFamilies,
            BimmuxException originalRollbackEx,
            ApplyProgressTracker progress,
            string familyPolicy = NativeFamilyPolicyHelper.PolicyExisting,
            ISet<string> excludedSyncKeys = null)
        {
            var candidates = new List<BisectCandidate>();
            int clampedStart = Math.Max(0, batchStartIndex);
            int clampedEnd = Math.Min(elements.Count, batchProcessedEnd);
            for (int i = clampedStart; i < clampedEnd; i++)
            {
                var el = elements[i];
                string sk = JsonCodec.GetString(el, "sync_key", string.Empty);
                if (excludedSyncKeys != null && !string.IsNullOrEmpty(sk) && excludedSyncKeys.Contains(sk))
                    continue;
                candidates.Add(new BisectCandidate
                {
                    SyncKey = sk,
                    Kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).ToLowerInvariant(),
                    Index = i
                });
            }

            if (candidates.Count == 0)
                return new BisectReport();

            List<Dictionary<string, object>> originalFailures = null;
            if (originalRollbackEx.Context != null &&
                originalRollbackEx.Context.TryGetValue("failures", out var fObj) &&
                fObj is List<Dictionary<string, object>> fList)
            {
                originalFailures = fList;
            }

            var candidateByIndex = new Dictionary<int, BisectCandidate>(candidates.Count);
            foreach (var c in candidates)
                candidateByIndex[c.Index] = c;

            var knownBatchFailure = BisectProbeResult.Fail(originalRollbackEx.Message, originalFailures);
            progress?.SetPhase("bisect_rollback");

            return RollbackBisector.FindCulprits(
                candidates,
                subset => RunBisectDryRunProbe(
                    doc, ir, coordCtx, elements, subset, sourceId, fallbackTypes,
                    applyAnnotations, applyColors, baseDir, sharedParamFile,
                    onlyPatterns, precompiledFamilies, familyPolicy, excludedSyncKeys),
                knownBatchFailure: knownBatchFailure,
                maxProbes: RollbackBisector.DefaultMaxProbes,
                isCancelled: () => progress?.IsCancelRequested == true,
                expandDependencies: subset =>
                {
                    var expandedIndices = RollbackBisector.ExpandWithDependencies(
                        elements, subset.Select(c => c.Index).ToList());
                    var expandedCandidates = new List<BisectCandidate>(expandedIndices.Count);
                    foreach (int idx in expandedIndices)
                    {
                        if (candidateByIndex.TryGetValue(idx, out var cand))
                            expandedCandidates.Add(cand);
                    }
                    return expandedCandidates;
                });
        }

        internal static BimmuxException BuildRollbackExceptionFromReport(
            BimmuxException originalRollbackEx,
            BisectReport report,
            LastElementContext lastElement)
        {
            if (report == null || (report.ProbeCount == 0 && report.Culprits.Count == 0))
                return originalRollbackEx;

            string statusName = originalRollbackEx.Context != null
                ? JsonCodec.GetString(originalRollbackEx.Context, "transaction_status", "RolledBack")
                : "RolledBack";
            List<Dictionary<string, object>> originalFailures = null;
            if (originalRollbackEx.Context != null &&
                originalRollbackEx.Context.TryGetValue("failures", out var fObj) &&
                fObj is List<Dictionary<string, object>> fList)
            {
                originalFailures = fList;
            }

            var culpritFailures = new List<Dictionary<string, object>>();
            var bisectCulpritDicts = new List<Dictionary<string, object>>();
            foreach (var c in report.Culprits)
            {
                bisectCulpritDicts.Add(c.ToDictionary());
                if (c.Failures != null && c.Failures.Count > 0)
                    culpritFailures.AddRange(c.Failures);
            }

            var mergedFailures = FailureCollector.MergeFailureDicts(originalFailures, culpritFailures);
            return BatchTransactionContext.BuildRollbackException(
                statusName,
                mergedFailures,
                resolveSyncKeyByElementId: null,
                lastElement: lastElement,
                culpritSyncKeys: report.CulpritSyncKeys,
                bisectCulprits: bisectCulpritDicts,
                bisectProbes: report.ProbeCount,
                bisectInteractionOnly: report.InteractionOnly);
        }

        private static BisectProbeResult RunBisectDryRunProbe(
            Document doc,
            Dictionary<string, object> ir,
            CoordContext coordCtx,
            List<Dictionary<string, object>> allElements,
            IReadOnlyList<BisectCandidate> subset,
            string sourceId,
            bool fallbackTypes,
            bool applyAnnotations,
            bool applyColors,
            string baseDir,
            SharedParameterFile sharedParamFile,
            IList<string> onlyPatterns,
            Dictionary<string, BimBuilder.PrecompiledFamilyInfo> precompiledFamilies,
            string familyPolicy = NativeFamilyPolicyHelper.PolicyExisting,
            ISet<string> excludedSyncKeys = null)
        {
            var probeWarnings = new List<Dictionary<string, object>>();
            var subsetIndices = subset.Select(c => c.Index).ToList();
            var expandedIndices = RollbackBisector.ExpandWithDependencies(allElements, subsetIndices);
            if (expandedIndices.Count == 0)
                return BisectProbeResult.Pass();

            var probeTracked = ElementTracker.ScanTrackedElements(doc, probeWarnings);
            var probeTrackedUids = new HashSet<string>(
                probeTracked.Values.Where(v => !string.IsNullOrEmpty(v.UniqueId)).Select(v => v.UniqueId),
                StringComparer.Ordinal);
            var probeIdToSyncKey = new Dictionary<long, string>();
            foreach (var kv in probeTracked)
                probeIdToSyncKey[kv.Value.ElementId] = kv.Key;

            using (var probeTx = new BatchTransactionContext(
                doc,
                "bimmux bisect dry-run probe",
                probeWarnings,
                resolveSyncKeyByElementId: id => probeIdToSyncKey.TryGetValue(id, out var sk) ? sk : null,
                dryRun: true))
            {
                try
                {
                    var probeBuildCtx = new BimBuildContext(
                        doc, coordCtx, fallbackTypes, baseDir, probeTracked, probeWarnings, probeTx, ir, sourceId, familyPolicy);
                    if (sharedParamFile != null)
                        probeBuildCtx.SharedParams = new SharedParamSession(sharedParamFile, doc);

                    probeTx.Start();

                    if (ir.ContainsKey("materials") || ir.ContainsKey("system_types") || ir.ContainsKey("family_definitions"))
                        BimBuilder.ApplyPass0Definitions(probeBuildCtx, ir, sourceId, precompiledFamilies, new ApplyBatch(0, null));

                    if (probeBuildCtx.SharedParams != null)
                    {
                        var subsetElements = expandedIndices.Select(idx => allElements[idx]).ToList();
                        var sharedPlan = BimBuilder.PlanSharedParametersForIr(
                            doc,
                            ir,
                            subsetElements,
                            probeBuildCtx.SharedParams,
                            probeTracked,
                            applyAnnotations,
                            onlyPatterns,
                            probeBuildCtx.FamilySymbols);
                        BimBuilder.ExecuteSharedParameterBindings(doc, probeBuildCtx.SharedParams, sharedPlan, probeWarnings);
                    }

                    foreach (int idx in expandedIndices)
                    {
                        var el = allElements[idx];
                        string syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
                        if (excludedSyncKeys != null && !string.IsNullOrEmpty(syncKey) && excludedSyncKeys.Contains(syncKey))
                            continue;
                        string kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).ToLowerInvariant();
                        probeTx.SetCurrentElement(syncKey, kind, idx, allElements.Count);

                        var hashes = ElementTracker.ComputeHashes(el, includeAnnotationWriteParams: applyAnnotations);
                        probeTracked.TryGetValue(syncKey, out var existing);
                        if (existing == null)
                        {
                            var adoptedRec = TryAdoptByUniqueId(doc, el, syncKey, kind, probeTracked, probeTrackedUids);
                            if (adoptedRec != null)
                            {
                                existing = adoptedRec;
                                probeTracked[syncKey] = adoptedRec;
                                probeTrackedUids.Add(adoptedRec.UniqueId);
                                probeBuildCtx.ElementsBySyncKey[syncKey] = adoptedRec.Element;
                                probeIdToSyncKey[adoptedRec.ElementId] = syncKey;
                                probeTx.RegisterCreatedElement(adoptedRec.ElementId, syncKey);
                            }
                        }
                        if (existing != null && !IsElementAlive(doc, existing.Element))
                        {
                            probeBuildCtx.ElementsBySyncKey.Remove(syncKey);
                            existing = null;
                        }

                        string plannedAction = ClassifyTrackedAction(
                            hasLiveElement: existing != null && existing.Element != null,
                            storedHashEncoded: existing?.ContentHash,
                            currentHashes: hashes,
                            applyAnnotations: applyAnnotations,
                            hasWriteParams: ElementTracker.HasWriteParameters(el),
                            colorsRequested: false);
                        if (plannedAction == "noop")
                            continue;

                        try
                        {
                            if (plannedAction == "updated_params_only")
                            {
                                BimBuilder.ApplyParametersAndAnnotations(probeBuildCtx, existing.Element, el, applyAnnotations, applyColors);
                                ElementTracker.Write(existing.Element, syncKey, sourceId, hashes.Encoded, existing.OriginOwner);
                                continue;
                            }

                            probeTx.BeginElement();
                            var itemRes = BimBuilder.Upsert(probeBuildCtx, el, existing, applyAnnotations, applyColors);
                            if (itemRes?.Element != null)
                            {
                                long eid = itemRes.Element.Id.Value;
                                probeIdToSyncKey[eid] = syncKey;
                                probeTx.RegisterCreatedElement(eid, syncKey);
                                probeBuildCtx.ElementsBySyncKey[syncKey] = itemRes.Element;
                            }
                            doc.Regenerate();
                            if (itemRes?.Element != null)
                            {
                                ElementTracker.Write(itemRes.Element, syncKey, sourceId, hashes.Encoded, existing?.OriginOwner);
                                probeTracked[syncKey] = new TrackRecord
                                {
                                    SyncKey = syncKey,
                                    SourceId = sourceId,
                                    ContentHash = hashes.Encoded,
                                    OriginOwner = existing?.OriginOwner,
                                    ElementId = itemRes.Element.Id.Value,
                                    UniqueId = itemRes.Element.UniqueId ?? string.Empty,
                                    Element = itemRes.Element
                                };
                            }
                            probeTx.EndElement(keep: true);
                        }
                        catch (BimmuxException be) when (string.Equals(be.ErrorCode, "REVIT_TRANSACTION_ROLLED_BACK", StringComparison.Ordinal))
                        {
                            throw;
                        }
                        catch
                        {
                            if (probeTx.EndElement(keep: false))
                                probeBuildCtx.ForgetUndoneElements();
                        }
                    }

                    probeTx.CommitForDryRunProbe();
                    return BisectProbeResult.Pass();
                }
                catch (BimmuxException be) when (string.Equals(be.ErrorCode, "REVIT_TRANSACTION_ROLLED_BACK", StringComparison.Ordinal))
                {
                    List<Dictionary<string, object>> failures = null;
                    if (be.Context != null &&
                        be.Context.TryGetValue("failures", out var fObj) &&
                        fObj is List<Dictionary<string, object>> fList)
                    {
                        failures = fList;
                    }
                    return BisectProbeResult.Fail(be.Message, failures);
                }
                catch (Exception ex)
                {
                    return BisectProbeResult.Fail(ex.Message);
                }
            }
        }
    }
}
