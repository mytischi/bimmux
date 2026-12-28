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
            string sharedParamsPath = null)
        {
            batch ??= new ApplyBatch(0, null);
            ValidateSchemaVersion(ir);
            var sharedParamFile = SharedParameterFile.LoadFromPath(sharedParamsPath);
            var elements = SortElementsTopologically(ExtractElements(ir));
            int famTotal = (ir.TryGetValue("family_definitions", out var fdRaw) && fdRaw is IList<object> fdList) ? fdList.Count : 0;
            progress?.SetTotals(famTotal, elements.Count);
            progress?.SetPhase("prepare");
            var sourceObj = JsonCodec.GetObject(ir, "source");
            var sourceId = JsonCodec.GetString(sourceObj, "id", "default") ?? "default";

            var ctx = new CoordContext(doc, ir);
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

            var results = new List<object>();
            var seenKeys = new HashSet<string>(StringComparer.Ordinal);
            var seenElementIds = new HashSet<long>(batch.ProtectedElementIds);
            var mepCurveIds = new List<ElementId>();
            var mepEquipIds = new List<ElementId>();
            int mepFittingsCreated = 0;
            int created = 0, updated = 0, adopted = 0, recreated = 0, skipped = 0, deleted = 0, failed = 0;
            var trackedUniqueIds = new HashSet<string>(
                tracked.Values.Where(v => !string.IsNullOrEmpty(v.UniqueId)).Select(v => v.UniqueId),
                StringComparer.Ordinal);
            if (batch.NextIndex == 0)
                PrescanAdoptedNativeKeys(doc, elements, tracked, trackedUniqueIds, batch);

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

            using (var txContext = new BatchTransactionContext(
                doc,
                "bimmux apply (" + sourceId + ")",
                warnings,
                resolveSyncKeyByElementId: id => elementIdToSyncKey.TryGetValue(id, out var sk) ? sk : null,
                onEarlyCommit: (committedCount, groupCount) => progress?.RecordEarlyCommit(committedCount, groupCount)))
            {
                var buildCtx = new BimBuildContext(doc, ctx, fallbackTypes, baseDir, tracked, warnings, txContext, ir, sourceId);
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
                Dictionary<string, BimBuilder.PrecompiledFamilyInfo> precompiledFamilies = null;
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
                        // Finished by an earlier call: only keep its identity for prune and MEP connections.
                        var doneKey = JsonCodec.GetString(el, "sync_key", string.Empty);
                        seenKeys.Add(doneKey);
                        if (tracked.TryGetValue(doneKey, out var done) && IsElementAlive(doc, done.Element))
                        {
                            seenElementIds.Add(done.ElementId);
                            batch.ProtectElementId(done.ElementId);
                            if (done.Element is MEPCurve)
                                mepCurveIds.Add(done.Element.Id);
                            else if (done.Element is FamilyInstance doneFi && doneFi.MEPModel?.ConnectorManager != null)
                                mepEquipIds.Add(doneFi.Id);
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
                    processedIdx++;
                    batch.AdvanceTo(processedIdx);
                    progress?.SetElementsProcessed(processedIdx);
                    var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
                    var kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).ToLowerInvariant();
                    var hashes = ElementTracker.ComputeHashes(el, includeAnnotationWriteParams: applyAnnotations);
                    seenKeys.Add(syncKey);

                    tracked.TryGetValue(syncKey, out var existing);
                    bool adoptedThisElement = false;
                    if (existing == null)
                    {
                        var adoptedRec = TryAdoptByUniqueId(doc, el, syncKey, kind, tracked, trackedUniqueIds);
                        if (adoptedRec != null)
                        {
                            existing = adoptedRec;
                            adoptedThisElement = true;
                            tracked[syncKey] = adoptedRec;
                            trackedUniqueIds.Add(adoptedRec.UniqueId);
                            buildCtx.ElementsBySyncKey[syncKey] = adoptedRec.Element;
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

                    var winningColor = applyColors ? BimBuilder.ResolveWinningAnnotationColor(el) : null;
                    bool colorsRequested = winningColor != null &&
                        BimBuilder.NeedsAnnotationColor(buildCtx, existing?.Element, winningColor.Value);
                    bool hasWriteParams = ElementTracker.HasWriteParameters(el);
                    string plannedAction = ClassifyTrackedAction(
                        hasLiveElement: existing != null && existing.Element != null,
                        storedHashEncoded: existing?.ContentHash,
                        currentHashes: hashes,
                        applyAnnotations: applyAnnotations,
                        hasWriteParams: hasWriteParams,
                        colorsRequested: colorsRequested);

                    if (plannedAction == "noop" &&
                        existing?.Element != null &&
                        (BimBuilder.NeedsRailingTypeRebind(buildCtx, existing.Element, el) ||
                         BimBuilder.NeedsThicknessTypeRebind(
                             doc, existing.Element, kind, el, buildCtx.FallbackTypes, applyDocUnitsToFeet * 304.8)))
                    {
                        plannedAction = "update";
                    }

                    // extensions.ifc is excluded from canonical content_hash, so detect changes against
                    // live Revit IFC_EXPORT_ELEMENT_AS / IFC_EXPORT_ELEMENT_TYPE_AS on otherwise-noop updates.
                    // Also trigger metadata-only update when --shared-params supplies missing/empty parameters.
                    if (plannedAction == "noop" &&
                        existing?.Element != null &&
                        (BimBuilder.NeedsIfcExportUpdate(doc, existing.Element, el) ||
                         BimBuilder.NeedsSharedParamMetadataUpdate(doc, existing.Element, el, applyAnnotations, buildCtx.SharedParams, buildCtx.SharedParams?.LastPlan, applyDocUnitsToFeet, buildCtx.CurtainInsertCellsByWall)))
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
                            BimBuilder.ApplyParametersAndAnnotations(buildCtx, existing.Element, el, applyAnnotations, applyColors);
                            ElementTracker.Write(existing.Element, syncKey, sourceId, hashes.Encoded, existing.OriginOwner);
                            existing.ContentHash = hashes.Encoded;
                            seenElementIds.Add(existing.ElementId);
                            batch.ProtectElementId(existing.ElementId);
                            if (existing.Element is MEPCurve)
                                mepCurveIds.Add(existing.Element.Id);
                            txContext.RecordElementMutated();
                            updated++;

                            results.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["sync_key"] = syncKey,
                                ["kind"] = kind,
                                ["action"] = "updated_params_only",
                                ["element_id"] = existing.ElementId,
                                ["unique_id"] = existing.UniqueId,
                                ["used_mesh_fallback"] = false
                            });
                            continue;
                        }

                        // Case C — Create or Full Upsert (including SketchEditScope in-place updates & UniqueId adoption)
                        txContext.BeginElement();
                        var itemRes = BimBuilder.Upsert(buildCtx, el, existing, applyAnnotations, applyColors);
                        // Revit reports an impossible wall or slab only when it regenerates: do it here, while the
                        // failure can still be tied to this element and undone alone.
                        doc.Regenerate();
                        if (itemRes?.Element != null)
                        {
                            long eid = itemRes.Element.Id.Value;
                            elementIdToSyncKey[eid] = syncKey;
                            seenElementIds.Add(eid);
                            batch.ProtectElementId(eid);
                            buildCtx.ElementsBySyncKey[syncKey] = itemRes.Element;
                        }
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

                        results.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = syncKey,
                            ["kind"] = kind,
                            ["action"] = reportedAction,
                            ["element_id"] = itemRes.Element.Id.Value,
                            ["unique_id"] = itemRes.Element.UniqueId,
                            ["used_mesh_fallback"] = itemRes.UsedMeshFallback
                        });
                    }
                    catch (Exception ex)
                    {
                        failed++;
                        if (txContext.EndElement(keep: false))
                            buildCtx.ForgetUndoneElements();
                        var be = BimmuxException.Classify(ex, syncKey);
                        var warnRec = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "bim_builder",
                            ["severity"] = "error",
                            ["code"] = be.ErrorCode,
                            ["sync_key"] = syncKey,
                            ["kind"] = kind,
                            ["message"] = be.Message,
                            ["retryable"] = be.Retryable
                        };
                        if (!string.IsNullOrWhiteSpace(be.Hint)) warnRec["hint"] = be.Hint;
                        if (be.Context != null && be.Context.Count > 0) warnRec["context"] = be.Context;
                        warnings.Add(warnRec);

                        var resRec = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = syncKey,
                            ["kind"] = kind,
                            ["action"] = "failed",
                            ["error_code"] = be.ErrorCode,
                            ["error"] = be.Message,
                            ["retryable"] = be.Retryable
                        };
                        if (!string.IsNullOrWhiteSpace(be.Hint)) resRec["hint"] = be.Hint;
                        if (be.Context != null && be.Context.Count > 0) resRec["context"] = be.Context;
                        results.Add(resRec);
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
                    throw;
                }
            }

            return BuildApplyResult();

            Dictionary<string, object> BuildApplyResult()
            {
            var applyRes = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["document"] = doc.Title ?? string.Empty,
                ["source_id"] = sourceId,
                ["origin"] = ctx.OriginMode,
                ["summary"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["created"] = created,
                    ["updated"] = updated,
                    ["adopted"] = adopted,
                    ["recreated"] = recreated,
                    ["deleted"] = deleted,
                    ["skipped"] = skipped,
                    ["failed"] = failed,
                    ["mep_fittings_created"] = mepFittingsCreated,
                    ["total"] = elements.Count
                },
                ["results"] = results
            };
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
}
