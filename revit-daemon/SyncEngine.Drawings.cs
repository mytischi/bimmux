using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    internal static partial class SyncEngine
    {
        private static List<Dictionary<string, object>> ExtractObjectList(Dictionary<string, object> dict, string key)
        {
            var list = new List<Dictionary<string, object>>();
            if (dict != null && dict.TryGetValue(key, out var raw) && raw is IList<object> arr)
            {
                foreach (var item in arr)
                {
                    if (item is Dictionary<string, object> obj)
                        list.Add(obj);
                }
            }
            return list;
        }

        private static Dictionary<string, object> BuildDrawingViewKeptWarning(
            string syncKey,
            long elementId,
            string viewName,
            bool isAdopted,
            bool hasUntracked)
        {
            string reason = isAdopted
                ? "view was adopted from an existing native Revit view"
                : "view still contains untracked view-specific elements";
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "drawings_prune",
                ["severity"] = "warning",
                ["code"] = "DRAWING_VIEW_KEPT",
                ["sync_key"] = syncKey ?? string.Empty,
                ["element_id"] = elementId,
                ["message"] = $"Kept drawing view '{viewName}' ('{syncKey}', id={elementId}) instead of pruning because {reason}."
            };
        }

        // ------------------------------------------------------------------
        // Pure-managed multi-pass dependency ordering (Phase 2b)
        // ------------------------------------------------------------------

        internal static int GetDrawingViewPassOrder(string kind)
        {
            switch ((kind ?? string.Empty).Trim().ToLowerInvariant())
            {
                case "floor_plan":
                case "ceiling_plan":
                case "section":
                case "drafting":
                    return 10; // Pass 1a
                case "elevation":
                    return 20; // Pass 1b (depends on host plan)
                case "detail":
                    return 25; // Pass 1b (depends on parent plan/section/elevation/detail)
                case "sheet":
                    return 30; // Pass 1c
                default:
                    return 40;
            }
        }

        internal static int GetDrawingItemPassOrder(string kind)
        {
            switch ((kind ?? string.Empty).Trim().ToLowerInvariant())
            {
                case "text_note":
                case "detail_line":
                case "filled_region":
                case "revision_cloud":
                case "annotation_symbol":
                    return 10; // Pass 2a
                case "tag":
                case "spot":
                case "dimension":
                    return 20; // Pass 2b (associative)
                case "viewport":
                    return 30; // Pass 2c (depends on sheet + view)
                default:
                    return 15;
            }
        }

        /// <summary>
        /// Sorts <c>drawings.views[]</c> into strict dependency order:
        /// Pass 1a (<c>floor_plan</c>, <c>ceiling_plan</c>, <c>section</c>, <c>drafting</c>),
        /// Pass 1b (<c>elevation</c>, <c>detail</c> topologically sorted on <c>parent_view_key</c>/<c>host_view_key</c>),
        /// Pass 1c (<c>sheet</c>).
        /// </summary>
        internal static List<Dictionary<string, object>> SortDrawingViewsForApply(IList<Dictionary<string, object>> views)
        {
            var result = new List<Dictionary<string, object>>();
            if (views == null || views.Count == 0)
                return result;

            int n = views.Count;
            var indexBySyncKey = new Dictionary<string, int>(StringComparer.Ordinal);
            var passOrder = new int[n];

            for (int i = 0; i < n; i++)
            {
                var v = views[i];
                string sk = JsonCodec.GetString(v, "sync_key", string.Empty)?.Trim() ?? string.Empty;
                string kind = JsonCodec.GetString(v, "kind", string.Empty);
                passOrder[i] = GetDrawingViewPassOrder(kind);
                if (!string.IsNullOrEmpty(sk) && !indexBySyncKey.ContainsKey(sk))
                    indexBySyncKey[sk] = i;
            }

            var inDegree = new int[n];
            var dependents = new List<int>[n];
            for (int i = 0; i < n; i++)
                dependents[i] = new List<int>();

            void AddDepEdge(int depIdx, int childIdx)
            {
                if (depIdx < 0 || depIdx == childIdx)
                    return;
                if (!dependents[depIdx].Contains(childIdx))
                {
                    dependents[depIdx].Add(childIdx);
                    inDegree[childIdx]++;
                }
            }

            for (int i = 0; i < n; i++)
            {
                var v = views[i];
                string parentKey = JsonCodec.GetString(v, "parent_view_key")?.Trim();
                if (!string.IsNullOrEmpty(parentKey) && indexBySyncKey.TryGetValue(parentKey, out int pIdx))
                    AddDepEdge(pIdx, i);

                string hostKey = JsonCodec.GetString(v, "host_view_key")?.Trim();
                if (!string.IsNullOrEmpty(hostKey) && indexBySyncKey.TryGetValue(hostKey, out int hIdx))
                    AddDepEdge(hIdx, i);
            }

            var emitted = new bool[n];
            int remaining = n;
            while (remaining > 0)
            {
                int bestIdx = -1;
                for (int i = 0; i < n; i++)
                {
                    if (emitted[i] || inDegree[i] != 0)
                        continue;
                    if (bestIdx < 0 ||
                        passOrder[i] < passOrder[bestIdx] ||
                        (passOrder[i] == passOrder[bestIdx] && i < bestIdx))
                    {
                        bestIdx = i;
                    }
                }

                if (bestIdx < 0)
                {
                    // Cycle fallback: emit remaining views by (passOrder, originalIndex)
                    for (int i = 0; i < n; i++)
                    {
                        if (emitted[i]) continue;
                        if (bestIdx < 0 ||
                            passOrder[i] < passOrder[bestIdx] ||
                            (passOrder[i] == passOrder[bestIdx] && i < bestIdx))
                        {
                            bestIdx = i;
                        }
                    }
                }

                emitted[bestIdx] = true;
                remaining--;
                result.Add(views[bestIdx]);

                foreach (int dep in dependents[bestIdx])
                {
                    if (inDegree[dep] > 0)
                        inDegree[dep]--;
                }
            }

            return result;
        }

        private static (int HasExplicit, long Value) GetViewportDetailNumberSortKey(Dictionary<string, object> item, string kind)
        {
            if (!string.Equals((kind ?? string.Empty).Trim(), "viewport", StringComparison.OrdinalIgnoreCase))
                return (0, 0L);

            if (item != null && item.TryGetValue("detail_number", out var dnObj) && dnObj != null)
            {
                try
                {
                    long parsed = Convert.ToInt64(dnObj, CultureInfo.InvariantCulture);
                    if (parsed >= 0)
                        return (0, parsed);
                }
                catch { }
            }

            return (1, long.MaxValue);
        }

        /// <summary>
        /// Sorts <c>drawings.items[]</c> into strict dependency order:
        /// Pass 2a (<c>text_note</c>, <c>detail_line</c>, <c>filled_region</c>, <c>revision_cloud</c>, <c>annotation_symbol</c>),
        /// Pass 2b (<c>tag</c>, <c>spot</c>, <c>dimension</c>),
        /// Pass 2c (<c>viewport</c>, with explicit <c>detail_number</c> ascending before <c>detail_number == null</c>).
        /// </summary>
        internal static List<Dictionary<string, object>> SortDrawingItemsForApply(IList<Dictionary<string, object>> items)
        {
            if (items == null || items.Count == 0)
                return new List<Dictionary<string, object>>();

            return items
                .Select((item, idx) =>
                {
                    string kind = JsonCodec.GetString(item, "kind", string.Empty);
                    var dnSort = GetViewportDetailNumberSortKey(item, kind);
                    return (Item: item, Order: GetDrawingItemPassOrder(kind), DnHasExplicit: dnSort.HasExplicit, DnValue: dnSort.Value, Index: idx);
                })
                .OrderBy(x => x.Order)
                .ThenBy(x => x.DnHasExplicit)
                .ThenBy(x => x.DnValue)
                .ThenBy(x => x.Index)
                .Select(x => x.Item)
                .ToList();
        }

        // ------------------------------------------------------------------
        // Plan: Drawings
        // ------------------------------------------------------------------

        private static Dictionary<string, object> PlanDrawings(
            Document doc,
            Dictionary<string, object> ir,
            string sourceId,
            bool prune,
            IList<string> onlyPatterns,
            Dictionary<string, TrackRecord> tracked,
            HashSet<string> elementSeenKeys,
            Dictionary<string, Level> levelsByName,
            List<Dictionary<string, object>> planWarnings,
            out bool drawingsHasChanges)
        {
            drawingsHasChanges = false;
            var drwObj = JsonCodec.FindObject(ir, "drawings");
            if (drwObj == null)
                return null;

            bool complete = JsonCodec.GetBool(drwObj, "complete", false);
            var views = ExtractObjectList(drwObj, "views");
            var items = ExtractObjectList(drwObj, "items");

            var allPresentBaseKeys = new HashSet<string>(elementSeenKeys, StringComparer.Ordinal);
            foreach (var v in views)
            {
                string sk = JsonCodec.GetString(v, "sync_key", string.Empty);
                if (!string.IsNullOrEmpty(sk)) allPresentBaseKeys.Add(sk);
            }
            foreach (var it in items)
            {
                string sk = JsonCodec.GetString(it, "sync_key", string.Empty);
                if (!string.IsNullOrEmpty(sk)) allPresentBaseKeys.Add(sk);
            }

            var levelsBySyncKey = new Dictionary<string, Level>(StringComparer.Ordinal);
            foreach (var kv in tracked)
            {
                if (kv.Value?.Element is Level lvl && lvl.IsValidObject)
                    levelsBySyncKey[kv.Key] = lvl;
            }

            var claimedViewIds = new HashSet<long>();
            foreach (var kv in tracked)
            {
                if (kv.Value?.Element is View)
                    claimedViewIds.Add(kv.Value.ElementId);
            }

            int createCount = 0, updateCount = 0, adoptCount = 0, deleteCount = 0, noopCount = 0;
            var changes = new List<object>();

            foreach (var v in views)
            {
                string sk = JsonCodec.GetString(v, "sync_key", string.Empty);
                string kind = (JsonCodec.GetString(v, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                var hashes = ElementTracker.ComputeHashes(v, includeAnnotationWriteParams: false);

                string action;
                long? existingId = null;

                if (tracked.TryGetValue(sk, out var rec) && rec.Element is View existingView && IsElementAlive(doc, existingView))
                {
                    existingId = rec.ElementId;
                    action = PlanActionForTracked(rec.ContentHash, v, hashes, applyAnnotations: false);
                    if (action == "noop") noopCount++;
                    else updateCount++;
                }
                else
                {
                    View adoptCandidate = null;
                    string uid = ExtractAdoptionUniqueId(v);
                    if (!string.IsNullOrWhiteSpace(uid) && doc.GetElement(uid) is View byUid &&
                        byUid.IsValidObject && !byUid.IsTemplate && !claimedViewIds.Contains(byUid.Id.Value))
                    {
                        adoptCandidate = byUid;
                    }
                    else if ((kind == "floor_plan" || kind == "ceiling_plan") && JsonCodec.GetBool(v, "primary", false))
                    {
                        string lvlRef = JsonCodec.GetString(v, "level", string.Empty);
                        Level lvl = null;
                        if (!string.IsNullOrEmpty(lvlRef))
                        {
                            if (!levelsBySyncKey.TryGetValue(lvlRef, out lvl))
                                levelsByName.TryGetValue(lvlRef, out lvl);
                        }
                        if (lvl != null)
                        {
                            var vt = kind == "floor_plan" ? ViewType.FloorPlan : ViewType.CeilingPlan;
                            adoptCandidate = BimBuilder.TryFindSafeAdoptablePlanView(
                                doc, lvl, vt, JsonCodec.GetString(v, "name", string.Empty), isPrimary: true, claimedViewIds);
                        }
                    }

                    if (adoptCandidate != null)
                    {
                        action = "adopt";
                        existingId = adoptCandidate.Id.Value;
                        claimedViewIds.Add(adoptCandidate.Id.Value);
                        adoptCount++;
                    }
                    else
                    {
                        action = "create";
                        createCount++;
                    }
                }

                changes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = sk,
                    ["kind"] = kind,
                    ["action"] = action,
                    ["element_id"] = existingId,
                    ["content_hash"] = hashes.FullHash
                });
            }

            foreach (var it in items)
            {
                string sk = JsonCodec.GetString(it, "sync_key", string.Empty);
                string kind = (JsonCodec.GetString(it, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                var hashes = ElementTracker.ComputeHashes(it, includeAnnotationWriteParams: false);

                string action;
                long? existingId = null;

                TrackRecord rec = null;
                if (tracked.TryGetValue(sk, out var directRec) && IsElementAlive(doc, directRec.Element))
                {
                    rec = directRec;
                }
                else if (tracked.TryGetValue(ViewCoordProjector.BuildSubKey(sk, 0), out var subRec) && IsElementAlive(doc, subRec.Element))
                {
                    rec = subRec;
                }

                if (rec != null)
                {
                    existingId = rec.ElementId;
                    action = PlanActionForTracked(rec.ContentHash, it, hashes, applyAnnotations: false);
                    if (action == "noop" && kind == "dimension" && rec.Element is Dimension liveDim)
                    {
                        ExtractAssociativeTargetKeys(it, kind, out int? expectedRefCount);
                        int? liveRefCount = liveDim.References?.Size;
                        if (AssociativeAnnotationHelpers.ShouldForceAssociativeRecreate(
                            kind,
                            isElementAlive: true,
                            referencedTargetKeys: null,
                            recreatedSyncKeys: null,
                            liveReferenceCount: liveRefCount,
                            expectedReferenceCount: expectedRefCount) ||
                            BimBuilder.NeedsDimensionTextOverrideUpdate(liveDim, it))
                        {
                            action = "update";
                        }
                    }
                    if (action == "noop") noopCount++;
                    else updateCount++;
                }
                else
                {
                    action = "create";
                    createCount++;
                }

                changes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = sk,
                    ["kind"] = kind,
                    ["action"] = action,
                    ["element_id"] = existingId,
                    ["content_hash"] = hashes.FullHash
                });
            }

            // Plan drawing pruning
            if (prune && complete && !string.IsNullOrEmpty(sourceId))
            {
                string drawingsSourceId = ElementTracker.GetDrawingsSourceId(sourceId);
                var groupedTracked = new Dictionary<string, List<TrackRecord>>(StringComparer.Ordinal);
                foreach (var kv in tracked)
                {
                    if (!string.Equals(kv.Value.SourceId, drawingsSourceId, StringComparison.Ordinal))
                        continue;
                    string baseKey = ViewCoordProjector.GetBaseSyncKey(kv.Key);
                    if (!groupedTracked.TryGetValue(baseKey, out var list))
                    {
                        list = new List<TrackRecord>();
                        groupedTracked[baseKey] = list;
                    }
                    list.Add(kv.Value);
                }

                foreach (var kv in groupedTracked.OrderBy(x => x.Key, StringComparer.Ordinal))
                {
                    var rep = kv.Value[0];
                    bool isView = rep.Element is View;
                    bool isAdopted = isView && ElementTracker.TryReadDrawingMeta(rep.Element)?.Adopted == true;
                    bool hasUntracked = isView && rep.Element is View vw && BimBuilder.HasUntrackedViewSpecificElements(doc, vw);

                    if (IsDrawingPrunable(
                        prune: true,
                        drawingsPresent: true,
                        drawingsComplete: complete,
                        sourceId: sourceId,
                        trackedSourceId: rep.SourceId,
                        trackedKey: rep.SyncKey,
                        allPresentBaseKeys: allPresentBaseKeys,
                        onlyPatterns: onlyPatterns,
                        batchComplete: true,
                        drawingFailedCount: 0,
                        isView: isView,
                        isAdoptedView: isAdopted,
                        hasUntrackedViewSpecificElements: hasUntracked,
                        out string keepReason))
                    {
                        deleteCount++;
                        changes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = kv.Key,
                            ["kind"] = isView ? "drawing_view" : "drawing_item",
                            ["action"] = "delete",
                            ["element_id"] = rep.ElementId
                        });
                    }
                    else if (keepReason == "DRAWING_VIEW_KEPT" && rep.Element is View keptView)
                    {
                        planWarnings.Add(BuildDrawingViewKeptWarning(kv.Key, rep.ElementId, keptView.Name, isAdopted, hasUntracked));
                    }
                }
            }

            drawingsHasChanges = (createCount + updateCount + adoptCount + deleteCount) > 0;
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["complete"] = complete,
                ["views"] = views.Count,
                ["items"] = items.Count,
                ["summary"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["create"] = createCount,
                    ["update"] = updateCount,
                    ["adopt"] = adoptCount,
                    ["delete"] = deleteCount,
                    ["noop"] = noopCount,
                    ["total"] = views.Count + items.Count
                },
                ["changes"] = changes
            };
        }

        // ------------------------------------------------------------------
        // Apply: Drawings (after all 3D element batches complete)
        // ------------------------------------------------------------------

        private static Dictionary<string, object> ApplyDrawings(
            BimBuildContext buildCtx,
            Dictionary<string, object> ir,
            string sourceId,
            bool prune,
            IList<string> onlyPatterns,
            Dictionary<string, TrackRecord> tracked,
            HashSet<string> elementSeenKeys,
            List<Dictionary<string, object>> warnings)
        {
            var drwObj = JsonCodec.FindObject(ir, "drawings");
            var annTypesList = ExtractObjectList(ir, "annotation_types");
            if (drwObj == null && annTypesList.Count == 0)
                return null;

            var doc = buildCtx.Doc;
            string drawingsSourceId = ElementTracker.GetDrawingsSourceId(sourceId);
            bool drawingsPresent = drwObj != null;
            bool drawingsComplete = drawingsPresent && JsonCodec.GetBool(drwObj, "complete", false);
            var views = drawingsPresent ? ExtractObjectList(drwObj, "views") : new List<Dictionary<string, object>>();
            var items = drawingsPresent ? ExtractObjectList(drwObj, "items") : new List<Dictionary<string, object>>();

            int created = 0, updated = 0, adopted = 0, deleted = 0, skipped = 0, failed = 0;
            int annTypesApplied = 0;
            var results = new List<object>();

            var annCtx = DrawingAnnotationContext.Build(doc);

            // 1. Annotation types pass -> Regenerate
            if (annTypesList.Count > 0)
            {
                annTypesApplied = BimBuilder.ApplyAnnotationTypes(buildCtx, annTypesList, annCtx, ref failed, results);
                doc.Regenerate();
            }

            var allPresentBaseKeys = new HashSet<string>(elementSeenKeys, StringComparer.Ordinal);
            foreach (var v in views)
            {
                string sk = JsonCodec.GetString(v, "sync_key", string.Empty);
                if (!string.IsNullOrEmpty(sk)) allPresentBaseKeys.Add(sk);
            }
            foreach (var it in items)
            {
                string sk = JsonCodec.GetString(it, "sync_key", string.Empty);
                if (!string.IsNullOrEmpty(sk)) allPresentBaseKeys.Add(sk);
            }

            var viewFramesByKey = new Dictionary<string, DrawingViewFrame>(StringComparer.Ordinal);
            var claimedViewIds = new HashSet<long>();

            // Pre-register any already-tracked views so partial IR items can target them even if views[] omits them
            foreach (var kv in tracked)
            {
                if (kv.Value?.Element is View tv && IsElementAlive(doc, tv) && !tv.IsTemplate)
                {
                    var meta = ElementTracker.TryReadDrawingMeta(tv);
                    viewFramesByKey[kv.Key] = BimBuilder.BuildDrawingViewFrame(tv, null, buildCtx.Ctx, meta?.FrameJson);
                }
            }

            // 2. Views pass (Pass 1a: plans/sections/drafting -> Pass 1b: elevations/details -> Pass 1c: sheets)
            var orderedViews = SortDrawingViewsForApply(views);
            bool anyViewMutated = false;
            foreach (var v in orderedViews)
            {
                string sk = JsonCodec.GetString(v, "sync_key", string.Empty);
                string kind = (JsonCodec.GetString(v, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                var hashes = ElementTracker.ComputeHashes(v, includeAnnotationWriteParams: false);

                tracked.TryGetValue(sk, out var existingRec);
                if (existingRec != null && !IsElementAlive(doc, existingRec.Element))
                    existingRec = null;

                if (existingRec != null && existingRec.Element is View existingView &&
                    BimBuilder.IsSupportedDrawingViewKind(kind) &&
                    PlanActionForTracked(existingRec.ContentHash, v, hashes, applyAnnotations: false) == "noop")
                {
                    skipped++;
                    claimedViewIds.Add(existingView.Id.Value);
                    var meta = ElementTracker.TryReadDrawingMeta(existingView);
                    viewFramesByKey[sk] = BimBuilder.BuildDrawingViewFrame(existingView, kind, buildCtx.Ctx, meta?.FrameJson);
                    results.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["sync_key"] = sk,
                        ["kind"] = kind,
                        ["action"] = "noop",
                        ["element_id"] = existingView.Id.Value,
                        ["unique_id"] = existingView.UniqueId
                    });
                    continue;
                }

                try
                {
                    buildCtx.TxContext.BeginElement();
                    var vRes = BimBuilder.UpsertDrawingView(
                        buildCtx, v, existingRec, claimedViewIds, drawingsSourceId, hashes.Encoded, viewFramesByKey);
                    doc.Regenerate();
                    buildCtx.TxContext.EndElement(keep: true);
                    buildCtx.TxContext.RecordElementMutated();

                    anyViewMutated = true;
                    if (vRes.Action == "recreated")
                        buildCtx.RecreatedSyncKeys.Add(sk);

                    viewFramesByKey[sk] = vRes.Frame;
                    tracked[sk] = new TrackRecord
                    {
                        SyncKey = sk,
                        SourceId = drawingsSourceId,
                        ContentHash = hashes.Encoded,
                        ElementId = vRes.View.Id.Value,
                        UniqueId = vRes.View.UniqueId,
                        IsViewOrViewSpecific = true,
                        Element = vRes.View
                    };

                    if (vRes.Action == "created") created++;
                    else if (vRes.Action == "adopted") adopted++;
                    else updated++;

                    results.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["sync_key"] = sk,
                        ["kind"] = kind,
                        ["action"] = vRes.Action,
                        ["element_id"] = vRes.View.Id.Value,
                        ["unique_id"] = vRes.View.UniqueId
                    });
                }
                catch (Exception ex)
                {
                    failed++;
                    buildCtx.TxContext.EndElement(keep: false);
                    RecordDrawingItemFailure(ex, sk, kind, warnings, results);
                }
            }

            if (anyViewMutated)
                doc.Regenerate();

            // 3. Items pass:
            //    Pass 2a: unhosted items (text_note, detail_line, filled_region, revision_cloud, annotation_symbol)
            //    -> doc.Regenerate()
            //    Pass 2b: associative items (tag, spot, dimension) with recreatedSyncKeys cascade rebuild
            //    -> doc.Regenerate()
            //    Pass 2c: viewports (depend on sheet + placed view)
            var orderedItems = SortDrawingItemsForApply(items);
            var pass2aItems = new List<Dictionary<string, object>>();
            var pass2bItems = new List<Dictionary<string, object>>();
            var pass2cItems = new List<Dictionary<string, object>>();
            foreach (var it in orderedItems)
            {
                int ord = GetDrawingItemPassOrder(JsonCodec.GetString(it, "kind", string.Empty));
                if (ord >= 30)
                    pass2cItems.Add(it);
                else if (ord == 20)
                    pass2bItems.Add(it);
                else
                    pass2aItems.Add(it);
            }

            bool anyPass2aMutated = false;
            bool anyPass2bMutated = false;
            void ProcessDrawingItem(Dictionary<string, object> it, bool isAssociative, bool isViewport)
            {
                string sk = JsonCodec.GetString(it, "sync_key", string.Empty);
                string kind = (JsonCodec.GetString(it, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                var hashes = ElementTracker.ComputeHashes(it, includeAnnotationWriteParams: false);

                bool forceRecreate = false;
                if (isAssociative)
                {
                    var targetKeys = ExtractAssociativeTargetKeys(it, kind, out int? expectedRefCount);
                    tracked.TryGetValue(sk, out var existingAssocRec);
                    bool isAlive = existingAssocRec != null && IsElementAlive(doc, existingAssocRec.Element);
                    int? liveRefCount = (kind == "dimension" && isAlive && existingAssocRec.Element is Dimension liveDim && liveDim.References != null)
                        ? liveDim.References.Size
                        : (int?)null;
                    forceRecreate = AssociativeAnnotationHelpers.ShouldForceAssociativeRecreate(
                        kind,
                        isAlive,
                        targetKeys,
                        buildCtx.RecreatedSyncKeys,
                        liveRefCount,
                        expectedRefCount);
                }
                else if (isViewport)
                {
                    string sheetKey = JsonCodec.GetString(it, "sheet_key")?.Trim();
                    string viewKey = JsonCodec.GetString(it, "view_key")?.Trim();
                    if ((!string.IsNullOrEmpty(sheetKey) && buildCtx.RecreatedSyncKeys.Contains(sheetKey)) ||
                        (!string.IsNullOrEmpty(viewKey) && buildCtx.RecreatedSyncKeys.Contains(viewKey)))
                    {
                        forceRecreate = true;
                    }
                }

                bool canNoopKind = BimBuilder.IsSupportedDrawingItemKind(kind);
                if (kind == "dimension")
                    canNoopKind = AssociativeAnnotationHelpers.IsSupportedDimensionKind(JsonCodec.GetString(it, "dim_kind", string.Empty));
                else if (kind == "spot")
                    canNoopKind = !string.Equals(JsonCodec.GetString(it, "spot_kind", string.Empty)?.Trim(), "slope", StringComparison.OrdinalIgnoreCase);

                if (!forceRecreate &&
                    canNoopKind &&
                    IsDrawingItemNoop(doc, it, sk, kind, hashes, tracked, out long noopId, out string noopUid))
                {
                    skipped++;
                    results.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["sync_key"] = sk,
                        ["kind"] = kind,
                        ["action"] = "noop",
                        ["element_id"] = noopId,
                        ["unique_id"] = noopUid
                    });
                    return;
                }

                try
                {
                    buildCtx.TxContext.BeginElement();
                    var iRes = BimBuilder.UpsertDrawingItem(
                        buildCtx, it, viewFramesByKey, annCtx, tracked, drawingsSourceId, hashes.Encoded, forceRecreate);
                    doc.Regenerate();
                    buildCtx.TxContext.EndElement(keep: true);
                    buildCtx.TxContext.RecordElementMutated();

                    if (isAssociative)
                        anyPass2bMutated = true;
                    else if (!isViewport)
                        anyPass2aMutated = true;

                    for (int k = 0; k < iRes.Elements.Count; k++)
                    {
                        var el = iRes.Elements[k];
                        string tk = iRes.TrackedKeys[k];
                        tracked[tk] = new TrackRecord
                        {
                            SyncKey = tk,
                            SourceId = drawingsSourceId,
                            ContentHash = hashes.Encoded,
                            ElementId = el.Id.Value,
                            UniqueId = el.UniqueId,
                            IsViewOrViewSpecific = true,
                            Element = el
                        };
                    }

                    if (iRes.Action == "created") created++;
                    else updated++;

                    var firstEl = iRes.Elements.FirstOrDefault();
                    results.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["sync_key"] = sk,
                        ["kind"] = kind,
                        ["action"] = iRes.Action,
                        ["element_id"] = firstEl?.Id.Value ?? -1L,
                        ["unique_id"] = firstEl?.UniqueId ?? string.Empty
                    });
                }
                catch (Exception ex)
                {
                    failed++;
                    buildCtx.TxContext.EndElement(keep: false);
                    RecordDrawingItemFailure(ex, sk, kind, warnings, results);
                }
            }

            foreach (var it in pass2aItems)
                ProcessDrawingItem(it, isAssociative: false, isViewport: false);

            if (pass2bItems.Count > 0 && (anyViewMutated || anyPass2aMutated || buildCtx.RecreatedSyncKeys.Count > 0))
                doc.Regenerate();

            foreach (var it in pass2bItems)
                ProcessDrawingItem(it, isAssociative: true, isViewport: false);

            if (pass2cItems.Count > 0 && (anyViewMutated || anyPass2aMutated || anyPass2bMutated))
                doc.Regenerate();

            foreach (var it in pass2cItems)
                ProcessDrawingItem(it, isAssociative: false, isViewport: true);

            // 4. Drawing prune pass (viewports first -> other non-view items -> views in reverse dependency order)
            if (prune && drawingsPresent && drawingsComplete && !string.IsNullOrEmpty(sourceId) && failed == 0)
            {
                var viewportGroups = new Dictionary<string, List<TrackRecord>>(StringComparer.Ordinal);
                var itemGroups = new Dictionary<string, List<TrackRecord>>(StringComparer.Ordinal);
                var viewGroups = new Dictionary<string, TrackRecord>(StringComparer.Ordinal);

                foreach (var kv in tracked)
                {
                    if (!string.Equals(kv.Value.SourceId, drawingsSourceId, StringComparison.Ordinal))
                        continue;
                    if (!IsElementAlive(doc, kv.Value.Element))
                        continue;

                    string baseKey = ViewCoordProjector.GetBaseSyncKey(kv.Key);
                    if (kv.Value.Element is View)
                    {
                        viewGroups[baseKey] = kv.Value;
                    }
                    else if (kv.Value.Element is Viewport)
                    {
                        if (!viewportGroups.TryGetValue(baseKey, out var vpList))
                        {
                            vpList = new List<TrackRecord>();
                            viewportGroups[baseKey] = vpList;
                        }
                        vpList.Add(kv.Value);
                    }
                    else
                    {
                        if (!itemGroups.TryGetValue(baseKey, out var list))
                        {
                            list = new List<TrackRecord>();
                            itemGroups[baseKey] = list;
                        }
                        list.Add(kv.Value);
                    }
                }

                bool anyItemsDeleted = false;
                void PruneItemGroupMap(Dictionary<string, List<TrackRecord>> groups, string itemKindLabel)
                {
                    foreach (var kv in groups.OrderBy(x => x.Key, StringComparer.Ordinal))
                    {
                        var rep = kv.Value[0];
                        if (!IsDrawingPrunable(
                            prune: true,
                            drawingsPresent: true,
                            drawingsComplete: true,
                            sourceId: sourceId,
                            trackedSourceId: rep.SourceId,
                            trackedKey: rep.SyncKey,
                            allPresentBaseKeys: allPresentBaseKeys,
                            onlyPatterns: onlyPatterns,
                            batchComplete: true,
                            drawingFailedCount: failed,
                            isView: false,
                            isAdoptedView: false,
                            hasUntrackedViewSpecificElements: false,
                            out _))
                        {
                            continue;
                        }

                        try
                        {
                            foreach (var seg in kv.Value)
                            {
                                var doomed = doc.GetElement(new ElementId(seg.ElementId));
                                if (doomed != null && doomed.IsValidObject)
                                    doc.Delete(doomed.Id);
                            }
                            deleted++;
                            anyItemsDeleted = true;
                            results.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["sync_key"] = kv.Key,
                                ["kind"] = itemKindLabel,
                                ["action"] = "deleted",
                                ["element_id"] = rep.ElementId
                            });
                        }
                        catch (Exception ex)
                        {
                            warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "drawings_prune",
                                ["severity"] = "warning",
                                ["sync_key"] = kv.Key,
                                ["message"] = "Failed deleting pruned drawing item: " + ex.Message
                            });
                        }
                    }
                }

                // Prune viewports BEFORE sheets/placed views and other drawing items
                PruneItemGroupMap(viewportGroups, "viewport");
                if (anyItemsDeleted)
                    doc.Regenerate();

                PruneItemGroupMap(itemGroups, "drawing_item");
                if (anyItemsDeleted)
                    doc.Regenerate();

                // Prune orphaned drawing views in reverse dependency order (sheets -> details -> elevations -> plans/sections/drafting)
                int ViewPruneOrder(View v)
                {
                    if (v is ViewSheet) return 10;
                    if (v.ViewType == ViewType.Detail) return 20;
                    if (v.ViewType == ViewType.Elevation) return 30;
                    return 40;
                }

                var orderedViewGroups = viewGroups
                    .OrderBy(x => x.Value.Element is View vw ? ViewPruneOrder(vw) : 50)
                    .ThenBy(x => x.Key, StringComparer.Ordinal)
                    .ToList();

                // Prune orphaned drawing views only if NOT adopted AND zero untracked view-specific elements/viewports
                foreach (var kv in orderedViewGroups)
                {
                    var rec = kv.Value;
                    var vw = doc.GetElement(new ElementId(rec.ElementId)) as View;
                    if (vw == null || !vw.IsValidObject)
                        continue;

                    var meta = ElementTracker.TryReadDrawingMeta(vw);
                    bool isAdopted = meta?.Adopted == true;
                    bool hasUntracked = BimBuilder.HasUntrackedViewSpecificElements(doc, vw);

                    if (!IsDrawingPrunable(
                        prune: true,
                        drawingsPresent: true,
                        drawingsComplete: true,
                        sourceId: sourceId,
                        trackedSourceId: rec.SourceId,
                        trackedKey: rec.SyncKey,
                        allPresentBaseKeys: allPresentBaseKeys,
                        onlyPatterns: onlyPatterns,
                        batchComplete: true,
                        drawingFailedCount: failed,
                        isView: true,
                        isAdoptedView: isAdopted,
                        hasUntrackedViewSpecificElements: hasUntracked,
                        out string keepReason))
                    {
                        if (keepReason == "DRAWING_VIEW_KEPT")
                            warnings.Add(BuildDrawingViewKeptWarning(kv.Key, rec.ElementId, vw.Name, isAdopted, hasUntracked));
                        continue;
                    }

                    try
                    {
                        string priorFrameJson = meta?.FrameJson;
                        bool wasElevation = vw.ViewType == ViewType.Elevation;
                        doc.Delete(vw.Id);
                        if (wasElevation && !string.IsNullOrWhiteSpace(priorFrameJson))
                        {
                            doc.Regenerate();
                            BimBuilder.TryDeleteEmptyElevationMarker(doc, priorFrameJson);
                        }
                        deleted++;
                        results.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = kv.Key,
                            ["kind"] = "drawing_view",
                            ["action"] = "deleted",
                            ["element_id"] = rec.ElementId
                        });
                    }
                    catch (Exception ex)
                    {
                        warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "drawings_prune",
                            ["severity"] = "warning",
                            ["sync_key"] = kv.Key,
                            ["message"] = "Failed deleting pruned drawing view: " + ex.Message
                        });
                    }
                }
            }

            // 5. Lightweight R1 + R2 + R3 QA checks whenever sheets or viewports were applied
            bool touchedSheetsOrViewports = views.Any(v =>
                    string.Equals(JsonCodec.GetString(v, "kind", string.Empty)?.Trim(), "sheet", StringComparison.OrdinalIgnoreCase)) ||
                pass2cItems.Count > 0;
            if (touchedSheetsOrViewports)
            {
                doc.Regenerate();
                var touchedSheetIds = new HashSet<long>();
                foreach (var v in views)
                {
                    if (!string.Equals(JsonCodec.GetString(v, "kind", string.Empty)?.Trim(), "sheet", StringComparison.OrdinalIgnoreCase))
                        continue;
                    string sk = JsonCodec.GetString(v, "sync_key", string.Empty);
                    if (!string.IsNullOrEmpty(sk) && viewFramesByKey.TryGetValue(sk, out var sf) && sf?.View is ViewSheet vs && vs.IsValidObject)
                        touchedSheetIds.Add(vs.Id.Value);
                }
                foreach (var vpItem in pass2cItems)
                {
                    string shKey = JsonCodec.GetString(vpItem, "sheet_key", string.Empty)?.Trim();
                    if (!string.IsNullOrEmpty(shKey) && viewFramesByKey.TryGetValue(shKey, out var sf) && sf?.View is ViewSheet vs && vs.IsValidObject)
                        touchedSheetIds.Add(vs.Id.Value);
                }

                try
                {
                    var qaFindings = DrawingQa.RunSheetLayoutChecks(doc, touchedSheetIds.Count > 0 ? touchedSheetIds : null);
                    if (qaFindings.Count > 0)
                        warnings.AddRange(qaFindings);
                }
                catch { }
            }

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["summary"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["created"] = created,
                    ["updated"] = updated,
                    ["adopted"] = adopted,
                    ["deleted"] = deleted,
                    ["skipped"] = skipped,
                    ["failed"] = failed,
                    ["annotation_types"] = annTypesApplied
                },
                ["results"] = results
            };
        }

        private static List<string> ExtractAssociativeTargetKeys(
            Dictionary<string, object> itemObj,
            string kind,
            out int? expectedRefCount)
        {
            expectedRefCount = null;
            var keys = new List<string>();
            if (itemObj == null)
                return keys;

            if (kind == "tag" || kind == "spot")
            {
                string tk = JsonCodec.GetString(itemObj, "target_key")?.Trim();
                if (!string.IsNullOrEmpty(tk))
                    keys.Add(tk);
                return keys;
            }

            if (kind == "dimension" && itemObj.TryGetValue("refs", out var rObj) && rObj is IList<object> refsList)
            {
                expectedRefCount = refsList.Count;
                foreach (var r in refsList)
                {
                    if (r is Dictionary<string, object> rd)
                    {
                        string tk = JsonCodec.GetString(rd, "target_key")?.Trim();
                        if (!string.IsNullOrEmpty(tk))
                            keys.Add(tk);
                    }
                }
            }

            return keys;
        }

        private static bool IsDrawingItemNoop(
            Document doc,
            Dictionary<string, object> itemObj,
            string syncKey,
            string kind,
            ElementHashes hashes,
            Dictionary<string, TrackRecord> tracked,
            out long elementId,
            out string uniqueId)
        {
            elementId = -1;
            uniqueId = string.Empty;

            if (kind == "detail_line")
            {
                var matchingRecs = new List<TrackRecord>();
                foreach (var kv in tracked)
                {
                    if (string.Equals(ViewCoordProjector.GetBaseSyncKey(kv.Key), syncKey, StringComparison.Ordinal))
                        matchingRecs.Add(kv.Value);
                }
                if (matchingRecs.Count == 0)
                    return false;

                foreach (var r in matchingRecs)
                {
                    if (!IsElementAlive(doc, r.Element))
                        return false;
                    if (PlanActionForTracked(r.ContentHash, itemObj, hashes, applyAnnotations: false) != "noop")
                        return false;
                }

                elementId = matchingRecs[0].ElementId;
                uniqueId = matchingRecs[0].UniqueId ?? string.Empty;
                return true;
            }

            if (!tracked.TryGetValue(syncKey, out var rec) || !IsElementAlive(doc, rec.Element))
                return false;

            if (PlanActionForTracked(rec.ContentHash, itemObj, hashes, applyAnnotations: false) != "noop")
                return false;

            // extensions.segment_texts is excluded from canonical content_hash, so detect changes against
            // live Revit dimension/segment text overrides on otherwise-noop dimension updates.
            if (kind == "dimension" && rec.Element is Dimension liveDim &&
                BimBuilder.NeedsDimensionTextOverrideUpdate(liveDim, itemObj))
            {
                return false;
            }

            elementId = rec.ElementId;
            uniqueId = rec.UniqueId ?? string.Empty;
            return true;
        }

        private static void RecordDrawingItemFailure(
            Exception ex,
            string syncKey,
            string kind,
            List<Dictionary<string, object>> warnings,
            List<object> results)
        {
            var be = BimmuxException.Classify(ex, syncKey);
            var warnRec = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "drawings",
                ["severity"] = "error",
                ["code"] = be.ErrorCode,
                ["sync_key"] = syncKey,
                ["kind"] = kind,
                ["message"] = be.Message,
                ["retryable"] = be.Retryable
            };
            if (!string.IsNullOrWhiteSpace(be.Hint)) warnRec["hint"] = be.Hint;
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
            results.Add(resRec);
        }

        // ------------------------------------------------------------------
        // Pull: Drawings & Referenced Annotation Types (opt-in include_drawings)
        // ------------------------------------------------------------------

        private static void PullDrawingsFromDocument(
            Document doc,
            CoordContext ctx,
            bool trackedOnly,
            bool hasCategoryFilter,
            out List<object> outViews,
            out List<object> outItems,
            out List<object> outAnnotationTypes,
            out bool drawingsComplete,
            List<object> outDiagnostics,
            Dictionary<long, string> pulledElementSyncKeys = null)
        {
            outViews = new List<object>();
            outItems = new List<object>();
            outAnnotationTypes = new List<object>();
            bool hadSkipped = false;
            int skippedUnsupportedViews = 0;
            int skippedUnsupportedItems = 0;

            var referencedTextTypes = new Dictionary<string, TextNoteType>(StringComparer.OrdinalIgnoreCase);
            var referencedLineStyles = new Dictionary<string, Category>(StringComparer.OrdinalIgnoreCase);
            var referencedFillRegionTypes = new Dictionary<string, FilledRegionType>(StringComparer.OrdinalIgnoreCase);

            var allTextTypes = new Dictionary<string, TextNoteType>(StringComparer.OrdinalIgnoreCase);
            foreach (TextNoteType tnt in new FilteredElementCollector(doc).OfClass(typeof(TextNoteType)))
                if (!string.IsNullOrEmpty(tnt.Name) && !allTextTypes.ContainsKey(tnt.Name))
                    allTextTypes[tnt.Name] = tnt;

            var allLineStyleCats = new Dictionary<string, Category>(StringComparer.OrdinalIgnoreCase);
            var linesRootCat = doc.Settings?.Categories?.get_Item(BuiltInCategory.OST_Lines);
            if (linesRootCat != null && linesRootCat.SubCategories != null)
            {
                foreach (Category sub in linesRootCat.SubCategories)
                {
                    if (!string.IsNullOrEmpty(sub.Name) && !allLineStyleCats.ContainsKey(sub.Name))
                        allLineStyleCats[sub.Name] = sub;
                }
            }

            var seenPrimaryLevelFloor = new HashSet<long>();
            var seenPrimaryLevelCeiling = new HashSet<long>();
            double? revCloudSpacingPaperFt = null;
            try
            {
                var revSettings = RevisionSettings.GetRevisionSettings(doc);
                if (revSettings != null && revSettings.RevisionCloudSpacing > 1e-6)
                    revCloudSpacingPaperFt = revSettings.RevisionCloudSpacing;
            }
            catch
            {
                // Keep null fallback when document has no RevisionSettings
            }

            // Collect and order candidate views so plan views precede elevations/sections, parent views precede details, and sheets run last
            var planViews = new List<(View View, string Kind)>();
            var otherPrimaryViews = new List<(View View, string Kind)>();
            var detailViews = new List<View>();
            var sheetViews = new List<ViewSheet>();

            foreach (View v in new FilteredElementCollector(doc).OfClass(typeof(View)))
            {
                if (v == null || !v.IsValidObject || v.IsTemplate)
                    continue;

                if (v.ViewType == ViewType.ThreeD || v.ViewType == ViewType.Schedule ||
                    v.ViewType == ViewType.ProjectBrowser || v.ViewType == ViewType.SystemBrowser ||
                    v.ViewType == ViewType.Legend || v.ViewType == ViewType.Internal ||
                    v.ViewType == ViewType.Undefined || v.ViewType == ViewType.PanelSchedule ||
                    v.ViewType == ViewType.ColumnSchedule || v.ViewType == ViewType.Walkthrough ||
                    v.ViewType == ViewType.Rendering || v.ViewType == ViewType.CostReport ||
                    v.ViewType == ViewType.LoadsReport || v.ViewType == ViewType.PresureLossReport)
                {
                    continue;
                }

                if (v is ViewPlan && v.ViewType == ViewType.FloorPlan) planViews.Add((v, "floor_plan"));
                else if (v is ViewPlan && v.ViewType == ViewType.CeilingPlan) planViews.Add((v, "ceiling_plan"));
                else if (v is ViewSection && v.ViewType == ViewType.Section) otherPrimaryViews.Add((v, "section"));
                else if (v is ViewSection && v.ViewType == ViewType.Elevation) otherPrimaryViews.Add((v, "elevation"));
                else if (v is ViewDrafting && v.ViewType == ViewType.DraftingView) otherPrimaryViews.Add((v, "drafting"));
                else if (v.ViewType == ViewType.Detail) detailViews.Add(v);
                else if (v is ViewSheet vs && v.ViewType == ViewType.DrawingSheet) sheetViews.Add(vs);
            }

            // Pre-index ElevationMarkers by elevation ViewId so elevation pull can resolve mark & host_view_key in O(1)
            var elevationMarkersByViewId = new Dictionary<long, ElevationMarker>();
            if (otherPrimaryViews.Any(x => x.Kind == "elevation"))
            {
                foreach (ElevationMarker em in new FilteredElementCollector(doc).OfClass(typeof(ElevationMarker)))
                {
                    if (em == null || !em.IsValidObject) continue;
                    int maxViews = em.MaximumViewCount;
                    for (int idx = 0; idx < maxViews; idx++)
                    {
                        try
                        {
                            var evId = em.GetViewId(idx);
                            if (evId != null && evId != ElementId.InvalidElementId && !elevationMarkersByViewId.ContainsKey(evId.Value))
                                elevationMarkersByViewId[evId.Value] = em;
                        }
                        catch { }
                    }
                }
            }

            // Order detail views topologically by GetCalloutParentId so nested details follow their parent detail
            var orderedDetailViews = new List<View>(detailViews.Count);
            if (detailViews.Count > 0)
            {
                var detailById = detailViews.ToDictionary(d => d.Id.Value, d => d);
                var visited = new HashSet<long>();
                void VisitDetail(View d)
                {
                    if (!visited.Add(d.Id.Value)) return;
                    try
                    {
                        var pid = d.GetCalloutParentId();
                        if (pid != null && pid != ElementId.InvalidElementId && detailById.TryGetValue(pid.Value, out var parentDet))
                            VisitDetail(parentDet);
                    }
                    catch { }
                    orderedDetailViews.Add(d);
                }
                foreach (var d in detailViews)
                    VisitDetail(d);
            }

            var orderedViewsToPull = new List<(View View, string Kind)>(planViews.Count + otherPrimaryViews.Count + orderedDetailViews.Count + sheetViews.Count);
            orderedViewsToPull.AddRange(planViews);
            orderedViewsToPull.AddRange(otherPrimaryViews);
            foreach (var dv in orderedDetailViews)
                orderedViewsToPull.Add((dv, "detail"));
            foreach (var sv in sheetViews)
                orderedViewsToPull.Add((sv, "sheet"));

            var pulledViewSyncKeysById = new Dictionary<long, string>();
            var pulledViewFramesById = new Dictionary<long, DrawingViewFrame>();
            var pulledViewFramesByKey = new Dictionary<string, DrawingViewFrame>(StringComparer.Ordinal);

            foreach (var (v, viewKind) in orderedViewsToPull)
            {
                var vTrack = ElementTracker.TryRead(v);
                if (trackedOnly && vTrack == null)
                    continue;

                var vMeta = ElementTracker.TryReadDrawingMeta(v);
                string viewSyncKey = !string.IsNullOrEmpty(vTrack?.SyncKey)
                    ? vTrack.SyncKey
                    : $"revit/{viewKind}/{v.UniqueId}";

                DrawingViewFrame frame = null;
                Dictionary<string, object> viewDict = null;

                try
                {
                    frame = BimBuilder.BuildDrawingViewFrame(v, viewKind, ctx, vMeta?.FrameJson);

                    if (viewKind == "floor_plan" || viewKind == "ceiling_plan")
                    {
                        var lvl = v.GenLevel;
                        if (lvl == null)
                            continue;

                        bool isPrimary = viewKind == "floor_plan"
                            ? seenPrimaryLevelFloor.Add(lvl.Id.Value)
                            : seenPrimaryLevelCeiling.Add(lvl.Id.Value);

                        object cropVal = null;
                        if (v.CropBoxActive && v.CropBox != null)
                        {
                            var cb = v.CropBox;
                            var xf = cb.Transform ?? Transform.Identity;
                            var p00 = xf.OfPoint(new XYZ(cb.Min.X, cb.Min.Y, 0));
                            var p10 = xf.OfPoint(new XYZ(cb.Max.X, cb.Min.Y, 0));
                            var p11 = xf.OfPoint(new XYZ(cb.Max.X, cb.Max.Y, 0));
                            var p01 = xf.OfPoint(new XYZ(cb.Min.X, cb.Max.Y, 0));
                            var pts = new[]
                            {
                                frame.UnprojectPoint(p00, ctx),
                                frame.UnprojectPoint(p10, ctx),
                                frame.UnprojectPoint(p11, ctx),
                                frame.UnprojectPoint(p01, ctx)
                            };
                            double minU = Math.Round(pts.Min(p => p.U), 4);
                            double minV = Math.Round(pts.Min(p => p.V), 4);
                            double maxU = Math.Round(pts.Max(p => p.U), 4);
                            double maxV = Math.Round(pts.Max(p => p.V), 4);
                            cropVal = new List<object>
                            {
                                new List<object> { minU, minV },
                                new List<object> { maxU, maxV }
                            };
                        }

                        viewDict = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = viewSyncKey,
                            ["kind"] = viewKind,
                            ["name"] = v.Name ?? string.Empty,
                            ["level"] = lvl.Name ?? string.Empty,
                            ["primary"] = isPrimary,
                            ["parent_view_key"] = null,
                            ["scale"] = (double)v.Scale,
                            ["crop"] = cropVal,
                            ["crop_visible"] = v.CropBoxVisible,
                            ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["unique_id"] = v.UniqueId ?? string.Empty,
                                ["element_id"] = v.Id.Value
                            }
                        };
                    }
                    else if (viewKind == "section" || viewKind == "elevation")
                    {
                        var s2 = ViewCoordProjector.WorldFeetToPlan(
                            frame.StartWorldFt.X, frame.StartWorldFt.Y,
                            ctx.ToFeetFactor, ctx.OriginFeet.X, ctx.OriginFeet.Y, ctx.RotationRad);
                        var e2 = ViewCoordProjector.WorldFeetToPlan(
                            frame.EndWorldFt.X, frame.EndWorldFt.Y,
                            ctx.ToFeetFactor, ctx.OriginFeet.X, ctx.OriginFeet.Y, ctx.RotationRad);

                        double nearIr = 0.0;
                        if (BimBuilder.TryParseSectionFrameJson(vMeta?.FrameJson, out _, out _, out _, out double parsedNear))
                            nearIr = parsedNear;

                        object farVal = null;
                        var farClipParam = v.get_Parameter(BuiltInParameter.VIEWER_BOUND_FAR_CLIPPING);
                        bool farActive = farClipParam != null && farClipParam.AsInteger() != 0;
                        if (farActive)
                        {
                            var lookDir = (-frame.RightUnit.Y, frame.RightUnit.X, 0.0);
                            var vOrig = v.Origin;
                            var farOffParam = v.get_Parameter(BuiltInParameter.VIEWER_BOUND_OFFSET_FAR);
                            if (farOffParam != null && farOffParam.HasValue)
                            {
                                double pulledFar = ViewCoordProjector.ComputePulledFarIr(
                                    frame.StartWorldFt,
                                    lookDir,
                                    (vOrig.X, vOrig.Y, vOrig.Z),
                                    farOffParam.AsDouble(),
                                    ctx.ToFeetFactor);
                                farVal = Math.Round(pulledFar, 4);
                            }
                            else if (v.CropBox != null)
                            {
                                double pulledFar = ViewCoordProjector.ComputePulledFarIr(
                                    frame.StartWorldFt,
                                    lookDir,
                                    (vOrig.X, vOrig.Y, vOrig.Z),
                                    v.CropBox.Max.Z - v.CropBox.Min.Z,
                                    ctx.ToFeetFactor);
                                farVal = Math.Round(pulledFar, 4);
                            }
                        }

                        object zRangeVal = null;
                        if (v.CropBoxActive && v.CropBox != null)
                        {
                            var cb = v.CropBox;
                            var xf = cb.Transform ?? Transform.Identity;
                            var pBot = xf.OfPoint(new XYZ(0, cb.Min.Y, cb.Max.Z));
                            var pTop = xf.OfPoint(new XYZ(0, cb.Max.Y, cb.Max.Z));
                            double zMin = Math.Round((pBot.Z - ctx.OriginFeet.Z) / ctx.ToFeetFactor, 4);
                            double zMax = Math.Round((pTop.Z - ctx.OriginFeet.Z) / ctx.ToFeetFactor, 4);
                            zRangeVal = new List<object> { Math.Min(zMin, zMax), Math.Max(zMin, zMax) };
                        }

                        string detNum = ViewCoordProjector.NormalizePulledViewDetailNumber(
                            v.get_Parameter(BuiltInParameter.VIEWER_DETAIL_NUMBER)?.AsString());
                        viewDict = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = viewSyncKey,
                            ["kind"] = viewKind,
                            ["name"] = v.Name ?? string.Empty,
                            ["number"] = detNum,
                            ["line"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["start"] = new List<object> { Math.Round(s2.U, 4), Math.Round(s2.V, 4) },
                                ["end"] = new List<object> { Math.Round(e2.U, 4), Math.Round(e2.V, 4) }
                            },
                            ["near"] = Math.Round(nearIr, 4),
                            ["far"] = farVal,
                            ["z_range"] = zRangeVal,
                            ["scale"] = (double)v.Scale,
                            ["crop_visible"] = v.CropBoxVisible,
                            ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["unique_id"] = v.UniqueId ?? string.Empty,
                                ["element_id"] = v.Id.Value
                            }
                        };
                        if (viewKind == "elevation")
                        {
                            elevationMarkersByViewId.TryGetValue(v.Id.Value, out var elevMarker);
                            var (pulledMark, pulledHostKey) = ExtractPulledElevationMarkAndHost(
                                doc,
                                vMeta?.FrameJson,
                                elevMarker,
                                planViews,
                                pulledViewSyncKeysById,
                                ctx);
                            viewDict["mark"] = pulledMark;
                            viewDict["host_view_key"] = pulledHostKey;
                        }
                    }
                    else if (viewKind == "detail")
                    {
                        string parentSyncKey = null;
                        DrawingViewFrame parentFrame = null;

                        try
                        {
                            var pid = v.GetCalloutParentId();
                            if (pid != null && pid != ElementId.InvalidElementId &&
                                pulledViewSyncKeysById.TryGetValue(pid.Value, out string psk) &&
                                pulledViewFramesById.TryGetValue(pid.Value, out var pf))
                            {
                                parentSyncKey = psk;
                                parentFrame = pf;
                            }
                        }
                        catch { }

                        if (parentFrame == null)
                        {
                            string storedParentKey = BimBuilder.TryReadFrameJsonString(vMeta?.FrameJson, "parent_view_key");
                            if (!string.IsNullOrWhiteSpace(storedParentKey) &&
                                pulledViewFramesByKey.TryGetValue(storedParentKey.Trim(), out var pfByKey))
                            {
                                parentSyncKey = storedParentKey.Trim();
                                parentFrame = pfByKey;
                            }
                        }

                        if (string.IsNullOrEmpty(parentSyncKey) || parentFrame == null || v.CropBox == null)
                        {
                            skippedUnsupportedViews++;
                            hadSkipped = true;
                            continue;
                        }

                        // Align pulled detail frame with parent's coordinate convention
                        if (parentFrame.IsSectionLike)
                        {
                            frame.DetailCoordMode = "section";
                            frame.StartWorldFt = parentFrame.StartWorldFt;
                            frame.EndWorldFt = parentFrame.EndWorldFt;
                            frame.RightUnit = parentFrame.RightUnit;
                        }
                        else
                        {
                            frame.DetailCoordMode = "plan";
                            frame.LevelElevFt = parentFrame.LevelElevFt;
                        }

                        var cb = v.CropBox;
                        var xf = cb.Transform ?? Transform.Identity;
                        var corners = new[]
                        {
                            parentFrame.UnprojectPoint(xf.OfPoint(new XYZ(cb.Min.X, cb.Min.Y, cb.Max.Z)), ctx),
                            parentFrame.UnprojectPoint(xf.OfPoint(new XYZ(cb.Max.X, cb.Min.Y, cb.Max.Z)), ctx),
                            parentFrame.UnprojectPoint(xf.OfPoint(new XYZ(cb.Max.X, cb.Max.Y, cb.Max.Z)), ctx),
                            parentFrame.UnprojectPoint(xf.OfPoint(new XYZ(cb.Min.X, cb.Max.Y, cb.Max.Z)), ctx)
                        };
                        double minU = Math.Round(corners.Min(p => p.U), 4);
                        double minV = Math.Round(corners.Min(p => p.V), 4);
                        double maxU = Math.Round(corners.Max(p => p.U), 4);
                        double maxV = Math.Round(corners.Max(p => p.V), 4);
                        if (maxU - minU <= 1e-4 || maxV - minV <= 1e-4)
                        {
                            skippedUnsupportedViews++;
                            hadSkipped = true;
                            continue;
                        }

                        string detNum = ViewCoordProjector.NormalizePulledViewDetailNumber(
                            v.get_Parameter(BuiltInParameter.VIEWER_DETAIL_NUMBER)?.AsString());
                        viewDict = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = viewSyncKey,
                            ["kind"] = "detail",
                            ["name"] = v.Name ?? string.Empty,
                            ["number"] = detNum,
                            ["parent_view_key"] = parentSyncKey,
                            ["region"] = new List<object>
                            {
                                new List<object> { minU, minV },
                                new List<object> { maxU, maxV }
                            },
                            ["mark"] = null,
                            ["scale"] = (double)Math.Max(1, v.Scale),
                            ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["unique_id"] = v.UniqueId ?? string.Empty,
                                ["element_id"] = v.Id.Value
                            }
                        };
                    }
                    else if (viewKind == "drafting")
                    {
                        viewDict = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = viewSyncKey,
                            ["kind"] = "drafting",
                            ["name"] = v.Name ?? string.Empty,
                            ["scale"] = (double)Math.Max(1, v.Scale),
                            ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["unique_id"] = v.UniqueId ?? string.Empty,
                                ["element_id"] = v.Id.Value
                            }
                        };
                    }
                    else if (viewKind == "sheet" && v is ViewSheet sheet)
                    {
                        var placedTb = BimBuilder.FindSheetTitleBlockInstance(doc, sheet);
                        double widthMm = 420.0;
                        double heightMm = 297.0;
                        object titleblockVal = null;

                        if (placedTb != null)
                        {
                            if (placedTb.Symbol != null)
                            {
                                titleblockVal = new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["family_name"] = placedTb.Symbol.FamilyName ?? string.Empty,
                                    ["type_name"] = placedTb.Symbol.Name ?? string.Empty
                                };
                            }

                            var bb = placedTb.get_BoundingBox(sheet);
                            if (bb != null)
                            {
                                double w = (bb.Max.X - bb.Min.X) * ViewCoordProjector.MmPerFoot;
                                double h = (bb.Max.Y - bb.Min.Y) * ViewCoordProjector.MmPerFoot;
                                if (w > 1.0 && h > 1.0)
                                {
                                    widthMm = Math.Round(w, 2);
                                    heightMm = Math.Round(h, 2);
                                }
                            }
                            else
                            {
                                var pw = placedTb.get_Parameter(BuiltInParameter.SHEET_WIDTH);
                                var ph = placedTb.get_Parameter(BuiltInParameter.SHEET_HEIGHT);
                                if (pw != null && pw.HasValue && ph != null && ph.HasValue)
                                {
                                    double w = pw.AsDouble() * ViewCoordProjector.MmPerFoot;
                                    double h = ph.AsDouble() * ViewCoordProjector.MmPerFoot;
                                    if (w > 1.0 && h > 1.0)
                                    {
                                        widthMm = Math.Round(w, 2);
                                        heightMm = Math.Round(h, 2);
                                    }
                                }
                            }
                        }

                        var sheetParams = ExtractPulledDrawingParameters(sheet, placedTb, isSheet: true);
                        string inferredSize = ViewCoordProjector.InferStandardPaperSizeName(widthMm, heightMm);
                        string orientation = widthMm >= heightMm ? "landscape" : "portrait";

                        viewDict = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = viewSyncKey,
                            ["kind"] = "sheet",
                            ["number"] = string.IsNullOrWhiteSpace(sheet.SheetNumber) ? "S-001" : sheet.SheetNumber.Trim(),
                            ["name"] = string.IsNullOrWhiteSpace(sheet.Name) ? "Unnamed" : sheet.Name.Trim(),
                            ["size"] = inferredSize,
                            ["orientation"] = orientation,
                            ["width_mm"] = widthMm,
                            ["height_mm"] = heightMm,
                            ["titleblock"] = titleblockVal,
                            ["parameters"] = sheetParams,
                            ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["unique_id"] = sheet.UniqueId ?? string.Empty,
                                ["element_id"] = sheet.Id.Value
                            }
                        };
                    }
                }
                catch (Exception ex)
                {
                    RecordPullElementSkippedWarning(outDiagnostics, v, $"drawing_view_{viewKind}", ex);
                    hadSkipped = true;
                    continue;
                }

                if (viewDict == null || frame == null)
                    continue;

                outViews.Add(viewDict);
                pulledViewSyncKeysById[v.Id.Value] = viewSyncKey;
                pulledViewFramesById[v.Id.Value] = frame;
                pulledViewFramesByKey[viewSyncKey] = frame;

                // Pull sheet viewports when this view is a ViewSheet
                if (v is ViewSheet pulledSheet)
                {
                    try
                    {
                        var vpIds = pulledSheet.GetAllViewports();
                        if (vpIds != null)
                        {
                            foreach (var vpId in vpIds)
                            {
                                var vp = doc.GetElement(vpId) as Viewport;
                                if (vp == null || !vp.IsValidObject)
                                    continue;

                                var vpTrack = ElementTracker.TryRead(vp);
                                if (trackedOnly && vpTrack == null)
                                    continue;

                                try
                                {
                                    if (vp.ViewId == null || !pulledViewSyncKeysById.TryGetValue(vp.ViewId.Value, out string placedViewKey))
                                    {
                                        skippedUnsupportedItems++;
                                        hadSkipped = true;
                                        continue;
                                    }

                                    View placedView = doc.GetElement(vp.ViewId) as View;
                                    XYZ regCenterFt = BimBuilder.GetViewportRegistrationCenterSheetFeet(vp, placedView);
                                    var (cxMm, cyMm) = frame.UnprojectPoint(regCenterFt, ctx);
                                    double rotDeg = ViewCoordProjector.ViewportRotationToDegrees(
                                        BimBuilder.FromRevitViewportRotation(vp.Rotation));

                                    object scaleVal = null;
                                    if (placedView != null && placedView.Scale > 0)
                                        scaleVal = (double)placedView.Scale;

                                    object detailNumVal = null;
                                    string rawDetNum = vp.get_Parameter(BuiltInParameter.VIEWPORT_DETAIL_NUMBER)?.AsString();
                                    if (!string.IsNullOrWhiteSpace(rawDetNum) &&
                                        long.TryParse(rawDetNum.Trim(), NumberStyles.None, CultureInfo.InvariantCulture, out long parsedDn) &&
                                        parsedDn >= 0)
                                    {
                                        detailNumVal = parsedDn;
                                    }

                                    object titleVal = null;
                                    string descStr = vp.get_Parameter(BuiltInParameter.VIEW_DESCRIPTION)?.AsString();
                                    if (!string.IsNullOrWhiteSpace(descStr))
                                    {
                                        titleVal = new Dictionary<string, object>(StringComparer.Ordinal)
                                        {
                                            ["visible"] = true,
                                            ["text"] = descStr.Trim()
                                        };
                                    }

                                    string vpKey = !string.IsNullOrEmpty(vpTrack?.SyncKey)
                                        ? vpTrack.SyncKey
                                        : $"revit/viewport/{vp.UniqueId}";

                                    outItems.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["sync_key"] = vpKey,
                                        ["kind"] = "viewport",
                                        ["sheet_key"] = viewSyncKey,
                                        ["view_key"] = placedViewKey,
                                        ["center_mm"] = new List<object> { Math.Round(cxMm, 4), Math.Round(cyMm, 4) },
                                        ["rotation_deg"] = rotDeg,
                                        ["scale"] = scaleVal,
                                        ["detail_number"] = detailNumVal,
                                        ["title"] = titleVal,
                                        ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                                        {
                                            ["unique_id"] = vp.UniqueId ?? string.Empty,
                                            ["element_id"] = vp.Id.Value
                                        }
                                    });
                                }
                                catch (Exception ex)
                                {
                                    RecordPullElementSkippedWarning(outDiagnostics, vp, "drawing_viewport", ex);
                                    hadSkipped = true;
                                }
                            }
                        }

                        // Count non-titleblock schedules placed on sheet as skipped unsupported items cleanly
                        foreach (ScheduleSheetInstance ssi in new FilteredElementCollector(doc, pulledSheet.Id).OfClass(typeof(ScheduleSheetInstance)))
                        {
                            if (ssi != null && ssi.IsValidObject && !ssi.IsTitleblockRevisionSchedule)
                            {
                                skippedUnsupportedItems++;
                                hadSkipped = true;
                            }
                        }
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, pulledSheet, "drawing_sheet_viewports", ex);
                        hadSkipped = true;
                    }
                }

                // Pull view-specific items belonging to this view (plans, sections, elevations, details, drafting, AND sheets)
                var detailCurveEntries = new List<(string SyncKey, DetailCurve Curve)>();
                var tagElements = new List<(Element Elem, TrackRecord Track)>();
                var spotElements = new List<(SpotDimension Spot, TrackRecord Track)>();
                var dimElements = new List<(Dimension Dim, TrackRecord Track)>();
                var symbolElements = new List<(FamilyInstance Inst, TrackRecord Track)>();

                foreach (Element el in new FilteredElementCollector(doc, v.Id).WhereElementIsNotElementType())
                {
                    if (el == null || !el.IsValidObject || el.Id == v.Id)
                        continue;
                    if (!el.ViewSpecific || el.OwnerViewId != v.Id)
                        continue;

                    var eTrack = ElementTracker.TryRead(el);
                    if (trackedOnly && eTrack == null)
                        continue;

                    if (el is TextNote tn)
                    {
                        try
                        {
                            string normText = ViewCoordProjector.NormalizeTextFromRevit(tn.Text);
                            if (string.IsNullOrWhiteSpace(normText))
                                continue;

                            var (ax, ay) = frame.UnprojectPoint(tn.Coord, ctx);
                            var tnt = doc.GetElement(tn.GetTypeId()) as TextNoteType;
                            string rawTypeName = tnt?.Name ?? "Text";
                            string emittedTypeName = rawTypeName;
                            object sizeMmVal = null;

                            if (ViewCoordProjector.TryParseTextSizeVariantName(rawTypeName, out string parsedBase, out double parsedSizeMm))
                            {
                                emittedTypeName = parsedBase;
                                sizeMmVal = Math.Round(parsedSizeMm, 4);
                                if (allTextTypes.TryGetValue(parsedBase, out var baseTnt))
                                    referencedTextTypes[parsedBase] = baseTnt;
                                else if (tnt != null)
                                    referencedTextTypes[emittedTypeName] = tnt;
                            }
                            else if (tnt != null)
                            {
                                referencedTextTypes[emittedTypeName] = tnt;
                            }

                            // Read text note rotation via TextNote.BaseDirection if available
                            double angleDeg = 0.0;
                            var baseDir = tn.BaseDirection;
                            if (baseDir != null && baseDir.GetLength() > 1e-6)
                            {
                                var planeRight = frame.GetPlaneRight(ctx);
                                var planeUp = frame.GetPlaneUp(ctx);
                                double rad = Math.Atan2(baseDir.DotProduct(planeUp), baseDir.DotProduct(planeRight));
                                angleDeg = Math.Round(rad * (180.0 / Math.PI), 4);
                                if (Math.Abs(angleDeg) < 1e-6) angleDeg = 0.0;
                            }

                            object leaderVal = null;
                            var leaders = tn.GetLeaders();
                            if (leaders != null && leaders.Count > 0)
                            {
                                var l0 = leaders[0];
                                var (lx, ly) = frame.UnprojectPoint(l0.End, ctx);
                                string lStyle = l0.LeaderShape == LeaderShape.Arc ? "curved" : "straight";
                                leaderVal = new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["to"] = new List<object> { Math.Round(lx, 4), Math.Round(ly, 4) },
                                    ["style"] = lStyle
                                };
                            }

                            string noteKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                                ? eTrack.SyncKey
                                : $"revit/text_note/{tn.UniqueId}";

                            outItems.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["sync_key"] = noteKey,
                                ["kind"] = "text_note",
                                ["view_key"] = viewSyncKey,
                                ["at"] = new List<object> { Math.Round(ax, 4), Math.Round(ay, 4) },
                                ["text"] = normText,
                                ["type_name"] = emittedTypeName,
                                ["size_mm"] = sizeMmVal,
                                ["angle_deg"] = angleDeg,
                                ["leader"] = leaderVal,
                                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["unique_id"] = tn.UniqueId ?? string.Empty,
                                    ["element_id"] = tn.Id.Value
                                }
                            });
                        }
                        catch (Exception ex)
                        {
                            RecordPullElementSkippedWarning(outDiagnostics, el, "drawing_text_note", ex);
                            hadSkipped = true;
                        }
                    }
                    else if (el is DetailCurve dc)
                    {
                        string dcKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                            ? eTrack.SyncKey
                            : $"revit/detail_line/{dc.UniqueId}";
                        detailCurveEntries.Add((dcKey, dc));
                    }
                    else if (el is FilledRegion fr)
                    {
                        try
                        {
                            var boundaries = fr.GetBoundaries();
                            if (boundaries == null || boundaries.Count == 0)
                                continue;

                            var loopsOut = new List<object>();
                            foreach (CurveLoop loop in boundaries)
                            {
                                var loopCurves = new List<object>();
                                foreach (Curve c in loop)
                                {
                                    var c2 = BimBuilder.UnprojectCurveTo2D(c, frame, ctx);
                                    if (c2 != null)
                                        loopCurves.Add(c2);
                                }
                                if (loopCurves.Count > 0)
                                    loopsOut.Add(loopCurves);
                            }
                            if (loopsOut.Count == 0)
                                continue;

                            var frType = doc.GetElement(fr.GetTypeId()) as FilledRegionType;
                            string frTypeName = frType?.Name ?? "Filled Region";
                            if (frType != null)
                                referencedFillRegionTypes[frTypeName] = frType;

                            string frKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                                ? eTrack.SyncKey
                                : $"revit/filled_region/{fr.UniqueId}";

                            string boundaryStyleName = ResolvePulledFilledRegionBoundaryStyle(doc, fr, out var boundaryStyleCat);
                            if (!string.IsNullOrEmpty(boundaryStyleName))
                            {
                                if (boundaryStyleCat == null)
                                    allLineStyleCats.TryGetValue(boundaryStyleName, out boundaryStyleCat);
                                if (!referencedLineStyles.ContainsKey(boundaryStyleName) || referencedLineStyles[boundaryStyleName] == null)
                                    referencedLineStyles[boundaryStyleName] = boundaryStyleCat;
                            }

                            outItems.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["sync_key"] = frKey,
                                ["kind"] = "filled_region",
                                ["view_key"] = viewSyncKey,
                                ["type_name"] = frTypeName,
                                ["boundary_style"] = boundaryStyleName,
                                ["loops"] = loopsOut,
                                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["unique_id"] = fr.UniqueId ?? string.Empty,
                                    ["element_id"] = fr.Id.Value
                                }
                            });
                        }
                        catch (Exception ex)
                        {
                            RecordPullElementSkippedWarning(outDiagnostics, el, "drawing_filled_region", ex);
                            hadSkipped = true;
                        }
                    }
                    else if (el is RevisionCloud rc)
                    {
                        try
                        {
                            var sketchCurves = rc.GetSketchCurves();
                            if (sketchCurves == null || sketchCurves.Count == 0)
                                continue;

                            var curvesOut = new List<object>();
                            foreach (Curve c in sketchCurves)
                            {
                                var c2 = BimBuilder.UnprojectCurveTo2D(c, frame, ctx);
                                if (c2 != null)
                                    curvesOut.Add(c2);
                            }
                            if (curvesOut.Count == 0)
                                continue;

                            var revEl = doc.GetElement(rc.RevisionId) as Revision;
                            string rcKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                                ? eTrack.SyncKey
                                : $"revit/revision_cloud/{rc.UniqueId}";

                            string rcStyleName = ResolvePulledRevisionCloudStyle(doc, v, rc, allLineStyleCats, out var rcStyleCat);
                            if (rcStyleCat == null)
                                allLineStyleCats.TryGetValue(rcStyleName, out rcStyleCat);
                            if (!referencedLineStyles.ContainsKey(rcStyleName) || referencedLineStyles[rcStyleName] == null)
                                referencedLineStyles[rcStyleName] = rcStyleCat;

                            int rcViewScale = v is ViewSheet ? 1 : Math.Max(1, v.Scale);
                            double rcArcLengthMm = revCloudSpacingPaperFt.HasValue
                                ? ViewCoordProjector.PaperFeetToModelMm(revCloudSpacingPaperFt.Value, rcViewScale)
                                : 400.0;
                            double rcArcLengthIr = v is ViewSheet
                                ? Math.Round(rcArcLengthMm, 4)
                                : Math.Round(rcArcLengthMm * ViewCoordProjector.FeetPerMm / ctx.ToFeetFactor, 4);

                            outItems.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["sync_key"] = rcKey,
                                ["kind"] = "revision_cloud",
                                ["view_key"] = viewSyncKey,
                                ["style"] = rcStyleName,
                                ["curves"] = curvesOut,
                                ["arc_length"] = rcArcLengthIr,
                                ["revision"] = string.IsNullOrWhiteSpace(revEl?.Description) ? null : revEl.Description.Trim(),
                                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["unique_id"] = rc.UniqueId ?? string.Empty,
                                    ["element_id"] = rc.Id.Value
                                }
                            });
                        }
                        catch (Exception ex)
                        {
                            RecordPullElementSkippedWarning(outDiagnostics, el, "drawing_revision_cloud", ex);
                            hadSkipped = true;
                        }
                    }
                    else if (el is FamilyInstance symInst &&
                             symInst.Category != null &&
                             symInst.Category.Id.Value == (long)BuiltInCategory.OST_GenericAnnotation)
                    {
                        symbolElements.Add((symInst, eTrack));
                    }
                    else if (el is IndependentTag || el is RoomTag || el is AreaTag)
                    {
                        tagElements.Add((el, eTrack));
                    }
                    else if (el is SpotDimension spot)
                    {
                        spotElements.Add((spot, eTrack));
                    }
                    else if (el is Dimension dim)
                    {
                        dimElements.Add((dim, eTrack));
                    }
                }

                // Pull generic annotation symbols (OST_GenericAnnotation)
                foreach (var (symInst, eTrack) in symbolElements)
                {
                    try
                    {
                        var pulledSym = PullDrawingAnnotationSymbol(symInst, eTrack, viewSyncKey, frame, ctx);
                        if (pulledSym != null)
                            outItems.Add(pulledSym);
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, symInst, "drawing_annotation_symbol", ex);
                        hadSkipped = true;
                    }
                }

                // Regroup DetailCurves by base sync_key in index order (and map each DetailCurve ID -> base key for dimensions)
                var detailCurveSyncKeyById = new Dictionary<long, string>();
                foreach (var (baseKey, segs) in ViewCoordProjector.GroupSubKeyItems(detailCurveEntries))
                {
                    try
                    {
                        var curvesOut = new List<object>();
                        string styleName = "Thin Lines";
                        Category styleCat = null;

                        foreach (var dc in segs)
                        {
                            detailCurveSyncKeyById[dc.Id.Value] = baseKey;
                            var c2 = BimBuilder.UnprojectCurveTo2D(dc.GeometryCurve, frame, ctx);
                            if (c2 != null)
                                curvesOut.Add(c2);
                            if (styleCat == null && dc.LineStyle is GraphicsStyle gs && gs.GraphicsStyleCategory != null)
                            {
                                styleCat = gs.GraphicsStyleCategory;
                                styleName = styleCat.Name;
                            }
                        }

                        if (curvesOut.Count == 0)
                            continue;

                        if (styleCat == null)
                            allLineStyleCats.TryGetValue(styleName, out styleCat);
                        if (!referencedLineStyles.ContainsKey(styleName) || referencedLineStyles[styleName] == null)
                            referencedLineStyles[styleName] = styleCat;

                        var first = segs[0];
                        outItems.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = baseKey,
                            ["kind"] = "detail_line",
                            ["view_key"] = viewSyncKey,
                            ["style"] = styleName,
                            ["curves"] = curvesOut,
                            ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["unique_id"] = first.UniqueId ?? string.Empty,
                                ["element_id"] = first.Id.Value
                            }
                        });
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, segs.FirstOrDefault(), "drawing_detail_line", ex);
                        hadSkipped = true;
                    }
                }

                // Pull tags (IndependentTag, RoomTag, AreaTag)
                foreach (var (tagEl, eTrack) in tagElements)
                {
                    try
                    {
                        var pulledTag = PullDrawingTag(doc, tagEl, eTrack, viewSyncKey, frame, ctx, pulledElementSyncKeys, detailCurveSyncKeyById);
                        if (pulledTag != null)
                            outItems.Add(pulledTag);
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, tagEl, "drawing_tag", ex);
                        hadSkipped = true;
                    }
                }

                // Pull spot dimensions (elevation, coordinate, slope)
                foreach (var (spot, eTrack) in spotElements)
                {
                    try
                    {
                        var pulledSpot = PullDrawingSpot(doc, spot, eTrack, viewSyncKey, frame, ctx, pulledElementSyncKeys, detailCurveSyncKeyById);
                        if (pulledSpot != null)
                            outItems.Add(pulledSpot);
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, spot, "drawing_spot", ex);
                        hadSkipped = true;
                    }
                }

                // Pull linear/aligned dimensions (skipping sketch/internal/unowned dims; counting angular/radial/diameter/arc_length as unsupported)
                foreach (var (dim, eTrack) in dimElements)
                {
                    try
                    {
                        var dimPullResult = PullDrawingDimension(
                            doc, dim, eTrack, viewSyncKey, frame, ctx, pulledElementSyncKeys, detailCurveSyncKeyById,
                            out bool isUnsupportedShape);
                        if (isUnsupportedShape)
                        {
                            skippedUnsupportedItems++;
                            hadSkipped = true;
                        }
                        else if (dimPullResult != null)
                        {
                            outItems.Add(dimPullResult);
                        }
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, dim, "drawing_dimension", ex);
                        hadSkipped = true;
                    }
                }
            }

            // Collect referenced annotation_types[] (plus transitive line_pattern and fill_pattern dependencies)
            CollectPulledAnnotationTypes(
                doc,
                referencedTextTypes,
                referencedLineStyles,
                referencedFillRegionTypes,
                outAnnotationTypes);

            if (skippedUnsupportedViews > 0 || skippedUnsupportedItems > 0)
            {
                outDiagnostics?.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["filter"] = "revit-daemon-pull",
                    ["level"] = "info",
                    ["code"] = "DRAWING_PULL_PARTIAL",
                    ["message"] = $"Skipped {skippedUnsupportedViews} unsupported view(s) and {skippedUnsupportedItems} unsupported annotation item(s) during drawing pull; drawings.complete set to false."
                });
            }

            drawingsComplete = !trackedOnly && !hasCategoryFilter && !hadSkipped;
        }

        internal static (List<object> MarkIr, string HostViewKey) ExtractPulledElevationMetaFromFrameJson(
            string frameJson,
            IReadOnlyDictionary<long, string> pulledViewSyncKeysById,
            double toFeetFactor,
            double originXFt,
            double originYFt,
            double rotationRad)
        {
            List<object> markIr = null;
            if (BimBuilder.TryReadFrameJsonPoint2(frameJson, "mark_ft", out double mxFt, out double myFt))
            {
                var (u, v) = ViewCoordProjector.WorldFeetToPlan(mxFt, myFt, toFeetFactor, originXFt, originYFt, rotationRad);
                markIr = new List<object> { Math.Round(u, 4), Math.Round(v, 4) };
            }

            string hostKey = BimBuilder.TryReadFrameJsonString(frameJson, "host_view_key");
            if (string.IsNullOrWhiteSpace(hostKey))
            {
                hostKey = null;
                if (pulledViewSyncKeysById != null &&
                    BimBuilder.TryReadFrameJsonLong(frameJson, "host_view_id", out long hostId) &&
                    pulledViewSyncKeysById.TryGetValue(hostId, out string resolvedById) &&
                    !string.IsNullOrWhiteSpace(resolvedById))
                {
                    hostKey = resolvedById;
                }
            }
            else
            {
                hostKey = hostKey.Trim();
            }

            return (markIr, hostKey);
        }

        private static (object MarkVal, string HostViewKey) ExtractPulledElevationMarkAndHost(
            Document doc,
            string frameJson,
            ElevationMarker elevMarker,
            List<(View View, string Kind)> planViews,
            Dictionary<long, string> pulledViewSyncKeysById,
            CoordContext ctx)
        {
            var (markIr, hostKey) = ExtractPulledElevationMetaFromFrameJson(
                frameJson,
                pulledViewSyncKeysById,
                ctx.ToFeetFactor,
                ctx.OriginFeet.X,
                ctx.OriginFeet.Y,
                ctx.RotationRad);

            if (elevMarker == null && BimBuilder.TryReadFrameJsonLong(frameJson, "marker_id", out long storedMarkerId) && storedMarkerId > 0)
            {
                elevMarker = doc.GetElement(new ElementId(storedMarkerId)) as ElevationMarker;
            }

            ViewPlan hostPlan = null;
            if (elevMarker != null && elevMarker.IsValidObject)
            {
                if (string.IsNullOrEmpty(hostKey) && planViews != null)
                {
                    if (elevMarker.OwnerViewId != null && elevMarker.OwnerViewId != ElementId.InvalidElementId &&
                        pulledViewSyncKeysById.TryGetValue(elevMarker.OwnerViewId.Value, out string ownerKey))
                    {
                        hostKey = ownerKey;
                        hostPlan = doc.GetElement(elevMarker.OwnerViewId) as ViewPlan;
                    }
                    else
                    {
                        foreach (var (pv, _) in planViews)
                        {
                            if (!(pv is ViewPlan vp) || !vp.IsValidObject) continue;
                            if (!pulledViewSyncKeysById.TryGetValue(vp.Id.Value, out string pKey)) continue;
                            try
                            {
                                bool presentInView = new FilteredElementCollector(doc, vp.Id)
                                    .OfClass(typeof(ElevationMarker))
                                    .Any(m => m.Id == elevMarker.Id);
                                if (presentInView)
                                {
                                    hostKey = pKey;
                                    hostPlan = vp;
                                    break;
                                }
                            }
                            catch { }
                        }
                    }
                }

                if (markIr == null)
                {
                    XYZ mPt = null;
                    if (elevMarker.Location is LocationPoint mlp)
                    {
                        mPt = mlp.Point;
                    }
                    else
                    {
                        View bbView = hostPlan ?? planViews?.Select(p => p.View).FirstOrDefault(pv => pv != null && pv.IsValidObject);
                        BoundingBoxXYZ mbb = null;
                        if (bbView != null)
                        {
                            try { mbb = elevMarker.get_BoundingBox(bbView); } catch { }
                        }
                        if (mbb == null)
                        {
                            try { mbb = elevMarker.get_BoundingBox(null); } catch { }
                        }
                        if (mbb != null && mbb.Min != null && mbb.Max != null)
                            mPt = 0.5 * (mbb.Min + mbb.Max);
                    }

                    if (mPt != null)
                    {
                        var (u, v) = ViewCoordProjector.WorldFeetToPlan(
                            mPt.X, mPt.Y, ctx.ToFeetFactor, ctx.OriginFeet.X, ctx.OriginFeet.Y, ctx.RotationRad);
                        markIr = new List<object> { Math.Round(u, 4), Math.Round(v, 4) };
                    }
                }
            }

            return (markIr, hostKey);
        }

        private static string ResolvePulledFilledRegionBoundaryStyle(
            Document doc,
            FilledRegion fr,
            out Category styleCat)
        {
            styleCat = null;
            if (doc == null || fr == null || !fr.IsValidObject)
                return null;

            var curveElemIds = new List<ElementId>();
            try
            {
                var depCurves = fr.GetDependentElements(new ElementClassFilter(typeof(CurveElement)));
                if (depCurves != null)
                    curveElemIds.AddRange(depCurves);
            }
            catch { }

            if (curveElemIds.Count == 0)
            {
                try
                {
                    var depSketches = fr.GetDependentElements(new ElementClassFilter(typeof(Sketch)));
                    if (depSketches != null)
                    {
                        foreach (var sid in depSketches)
                        {
                            if (doc.GetElement(sid) is Sketch sk)
                            {
                                foreach (var eid in sk.GetAllElements())
                                    curveElemIds.Add(eid);
                            }
                        }
                    }
                }
                catch { }
            }

            foreach (var cid in curveElemIds)
            {
                if (!(doc.GetElement(cid) is CurveElement ce) || !ce.IsValidObject)
                    continue;

                GraphicsStyle gs = ce.LineStyle as GraphicsStyle;
                if (gs == null)
                {
                    var gsId = ce.get_Parameter(BuiltInParameter.BUILDING_CURVE_GSTYLE)?.AsElementId();
                    if (gsId != null && gsId != ElementId.InvalidElementId)
                        gs = doc.GetElement(gsId) as GraphicsStyle;
                }
                if (gs == null)
                    continue;

                var cat = gs.GraphicsStyleCategory;
                bool isInvisible = cat != null && cat.Id.Value == (long)BuiltInCategory.OST_InvisibleLines;
                string rawName = cat?.Name ?? gs.Name;
                string normalized = ViewCoordProjector.NormalizePulledBoundaryLineStyle(rawName, isInvisible);
                if (normalized == null)
                    return null;
                styleCat = cat;
                return normalized;
            }

            return null;
        }

        private static string ResolvePulledRevisionCloudStyle(
            Document doc,
            View view,
            RevisionCloud rc,
            Dictionary<string, Category> allLineStyleCats,
            out Category styleCat)
        {
            styleCat = null;
            const string fallback = "Thin Lines";
            if (doc == null || view == null || rc == null || !rc.IsValidObject)
                return fallback;

            OverrideGraphicSettings ogs = null;
            try { ogs = view.GetElementOverrides(rc.Id); } catch { }

            bool hasColor = ogs != null && ogs.ProjectionLineColor != null && ogs.ProjectionLineColor.IsValid;
            bool hasWeight = ogs != null && ogs.ProjectionLineWeight > 0 && ogs.ProjectionLineWeight <= 16;
            bool hasPat = ogs != null && ogs.ProjectionLinePatternId != null && ogs.ProjectionLinePatternId != ElementId.InvalidElementId;

            if (hasColor || hasWeight || hasPat)
            {
                var rcMeta = ElementTracker.TryReadDrawingMeta(rc);
                string storedStyle = BimBuilder.TryReadFrameJsonString(rcMeta?.FrameJson, "style");
                if (!string.IsNullOrWhiteSpace(storedStyle) &&
                    allLineStyleCats != null &&
                    allLineStyleCats.TryGetValue(storedStyle.Trim(), out var storedCat) &&
                    storedCat != null)
                {
                    styleCat = storedCat;
                    return storedCat.Name;
                }

                if (allLineStyleCats != null)
                {
                    Category bestCat = null;
                    int bestScore = 0;
                    foreach (var kv in allLineStyleCats)
                    {
                        var cat = kv.Value;
                        if (cat == null) continue;
                        int score = 0;
                        bool mismatch = false;

                        if (hasColor)
                        {
                            var cc = cat.LineColor;
                            if (cc != null && cc.IsValid &&
                                cc.Red == ogs.ProjectionLineColor.Red &&
                                cc.Green == ogs.ProjectionLineColor.Green &&
                                cc.Blue == ogs.ProjectionLineColor.Blue)
                                score += 4;
                            else
                                mismatch = true;
                        }
                        if (hasWeight)
                        {
                            int? cw = cat.GetLineWeight(GraphicsStyleType.Projection);
                            if (cw.HasValue && cw.Value == ogs.ProjectionLineWeight)
                                score += 2;
                            else
                                mismatch = true;
                        }
                        if (hasPat)
                        {
                            var cp = cat.GetLinePatternId(GraphicsStyleType.Projection);
                            if (cp != null && cp == ogs.ProjectionLinePatternId)
                                score += 3;
                            else
                                mismatch = true;
                        }

                        if (!mismatch && score > bestScore)
                        {
                            bestScore = score;
                            bestCat = cat;
                        }
                    }

                    if (bestCat != null)
                    {
                        styleCat = bestCat;
                        return bestCat.Name;
                    }
                }
            }

            var metaFallback = ElementTracker.TryReadDrawingMeta(rc);
            string metaStyle = BimBuilder.TryReadFrameJsonString(metaFallback?.FrameJson, "style");
            if (!string.IsNullOrWhiteSpace(metaStyle) &&
                allLineStyleCats != null &&
                allLineStyleCats.TryGetValue(metaStyle.Trim(), out var mCat) &&
                mCat != null)
            {
                styleCat = mCat;
                return mCat.Name;
            }

            if (rc.Category != null && !string.IsNullOrWhiteSpace(rc.Category.Name) &&
                allLineStyleCats != null && allLineStyleCats.TryGetValue(rc.Category.Name, out var rcCat) &&
                rcCat != null)
            {
                styleCat = rcCat;
                return rcCat.Name;
            }

            return fallback;
        }

        private static Dictionary<string, object> ExtractPulledDrawingParameters(
            Element primaryElem,
            Element secondaryElem,
            bool isSheet)
        {
            var result = new Dictionary<string, object>(StringComparer.Ordinal);

            void CollectFrom(Element el)
            {
                if (el == null || !el.IsValidObject)
                    return;

                if (isSheet)
                {
                    var sheetBips = new[]
                    {
                        BuiltInParameter.SHEET_DRAWN_BY,
                        BuiltInParameter.SHEET_CHECKED_BY,
                        BuiltInParameter.SHEET_DESIGNED_BY,
                        BuiltInParameter.SHEET_APPROVED_BY,
                        BuiltInParameter.SHEET_ISSUE_DATE,
                        BuiltInParameter.SHEET_CURRENT_REVISION,
                        BuiltInParameter.SHEET_CURRENT_REVISION_DATE,
                        BuiltInParameter.SHEET_CURRENT_REVISION_DESCRIPTION
                    };
                    foreach (var bip in sheetBips)
                    {
                        var p = el.get_Parameter(bip);
                        if (p == null || p.IsReadOnly || !p.HasValue || p.StorageType == StorageType.ElementId)
                            continue;
                        string pName = p.Definition?.Name;
                        if (string.IsNullOrWhiteSpace(pName) || result.ContainsKey(pName))
                            continue;
                        var val = ReadPulledParameterValue(p);
                        if (val != null)
                            result[pName] = val;
                    }
                }
                else
                {
                    var symBips = new[]
                    {
                        BuiltInParameter.ALL_MODEL_MARK,
                        BuiltInParameter.ALL_MODEL_INSTANCE_COMMENTS
                    };
                    foreach (var bip in symBips)
                    {
                        var p = el.get_Parameter(bip);
                        if (p == null || p.IsReadOnly || !p.HasValue || p.StorageType == StorageType.ElementId)
                            continue;
                        string pName = p.Definition?.Name;
                        if (string.IsNullOrWhiteSpace(pName) || result.ContainsKey(pName))
                            continue;
                        var val = ReadPulledParameterValue(p);
                        if (val != null)
                            result[pName] = val;
                    }
                }

                foreach (Parameter p in el.Parameters)
                {
                    if (p == null || p.IsReadOnly || !p.HasValue || p.StorageType == StorageType.ElementId)
                        continue;
                    string pName = p.Definition?.Name;
                    if (string.IsNullOrWhiteSpace(pName) || result.ContainsKey(pName))
                        continue;

                    if (p.Definition is InternalDefinition idef)
                    {
                        var bip = idef.BuiltInParameter;
                        if (bip == BuiltInParameter.SHEET_NUMBER ||
                            bip == BuiltInParameter.SHEET_NAME ||
                            bip == BuiltInParameter.VIEW_NAME)
                            continue;

                        bool isCustom = p.IsShared || bip == BuiltInParameter.INVALID;
                        bool isAgr = pName.StartsWith("RUS_", StringComparison.OrdinalIgnoreCase) ||
                            pName.IndexOf("МССК", StringComparison.OrdinalIgnoreCase) >= 0;
                        if (!isCustom && !isAgr)
                            continue;
                    }

                    var val = ReadPulledParameterValue(p);
                    if (val != null)
                        result[pName] = val;
                }
            }

            CollectFrom(primaryElem);
            CollectFrom(secondaryElem);
            return result;
        }

        private static Dictionary<string, object> PullDrawingAnnotationSymbol(
            FamilyInstance symInst,
            TrackRecord eTrack,
            string viewSyncKey,
            DrawingViewFrame frame,
            CoordContext ctx)
        {
            if (symInst == null || !symInst.IsValidObject || symInst.Symbol == null)
                return null;

            string famName = symInst.Symbol.FamilyName?.Trim();
            string typeName = symInst.Symbol.Name?.Trim();
            if (string.IsNullOrEmpty(famName) || string.IsNullOrEmpty(typeName))
                return null;

            XYZ pos = null;
            if (symInst.Location is LocationPoint lp)
            {
                pos = lp.Point;
            }
            else
            {
                var bb = symInst.get_BoundingBox(frame.View) ?? symInst.get_BoundingBox(null);
                if (bb != null)
                    pos = 0.5 * (bb.Min + bb.Max);
            }
            if (pos == null)
                return null;

            var (atU, atV) = frame.UnprojectPoint(pos, ctx);

            double angleDeg = 0.0;
            try
            {
                var xf = symInst.GetTotalTransform();
                if (xf != null && xf.BasisX != null && xf.BasisX.GetLength() > 1e-6)
                {
                    XYZ bx = xf.BasisX.Normalize();
                    XYZ planeRight = frame.GetPlaneRight(ctx);
                    XYZ planeUp = frame.GetPlaneUp(ctx);
                    angleDeg = ViewCoordProjector.ExtractAnnotationSymbolAngleDeg(
                        bx.DotProduct(planeRight),
                        bx.DotProduct(planeUp),
                        symInst.Mirrored);
                }
            }
            catch
            {
                angleDeg = 0.0;
            }

            var symParams = ExtractPulledDrawingParameters(symInst, secondaryElem: null, isSheet: false);
            string symKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                ? eTrack.SyncKey
                : $"revit/annotation_symbol/{symInst.UniqueId}";

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = symKey,
                ["kind"] = "annotation_symbol",
                ["view_key"] = viewSyncKey,
                ["family_name"] = famName,
                ["type_name"] = typeName,
                ["at"] = new List<object> { Math.Round(atU, 4), Math.Round(atV, 4) },
                ["angle_deg"] = angleDeg,
                ["mirrored"] = symInst.Mirrored,
                ["parameters"] = symParams,
                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["unique_id"] = symInst.UniqueId ?? string.Empty,
                    ["element_id"] = symInst.Id.Value
                }
            };
        }

        private static string ResolvePulledTargetSyncKey(
            Element targetElem,
            Dictionary<long, string> pulledElementSyncKeys,
            Dictionary<long, string> detailCurveSyncKeyById)
        {
            if (targetElem == null || !targetElem.IsValidObject)
                return null;

            var tr = ElementTracker.TryRead(targetElem);
            if (!string.IsNullOrEmpty(tr?.SyncKey))
                return targetElem is DetailCurve ? ViewCoordProjector.GetBaseSyncKey(tr.SyncKey) : tr.SyncKey;

            if (detailCurveSyncKeyById != null && detailCurveSyncKeyById.TryGetValue(targetElem.Id.Value, out string dcKey) && !string.IsNullOrEmpty(dcKey))
                return dcKey;

            if (pulledElementSyncKeys != null && pulledElementSyncKeys.TryGetValue(targetElem.Id.Value, out string pulledKey) && !string.IsNullOrEmpty(pulledKey))
                return pulledKey;

            string kindSlug = InferFallbackPullTargetKind(targetElem);
            return $"revit/{kindSlug}/{targetElem.UniqueId}";
        }

        private static string InferFallbackPullTargetKind(Element el)
        {
            if (el is Grid) return "grid";
            if (el is Level) return "level";
            if (el is Wall) return "wall";
            if (el is Floor) return "floor";
            if (el is Ceiling) return "ceiling";
            if (el is RoofBase) return "roof";
            if (el is Toposolid) return "toposolid";
            if (el is Room) return "room";
            if (el is Area) return "area";
            if (el is DetailCurve) return "detail_line";
            if (el is FamilyInstance) return "family_instance";
            return "element";
        }

        private static Dictionary<string, object> PullDrawingTag(
            Document doc,
            Element tagEl,
            TrackRecord eTrack,
            string viewSyncKey,
            DrawingViewFrame frame,
            CoordContext ctx,
            Dictionary<long, string> pulledElementSyncKeys,
            Dictionary<long, string> detailCurveSyncKeyById)
        {
            Element hostElem = null;
            XYZ headPos = null;
            XYZ hostCenterPos = null;
            bool hasLeader = false;
            string famName = null;
            string typeName = null;
            string tagText = null;

            if (tagEl is IndependentTag itag)
            {
                if (itag.IsOrphaned)
                    return null;
                var localIds = itag.GetTaggedLocalElementIds();
                if (localIds != null && localIds.Count > 0)
                    hostElem = doc.GetElement(localIds.First());
                if (hostElem == null)
                    return null;

                headPos = itag.TagHeadPosition;
                hasLeader = itag.HasLeader;
                try { tagText = itag.TagText; }
                catch (Autodesk.Revit.Exceptions.InvalidOperationException) { tagText = null; }

                if (doc.GetElement(itag.GetTypeId()) is FamilySymbol sym)
                {
                    famName = sym.FamilyName;
                    typeName = sym.Name;
                }

                if (hasLeader && itag.LeaderEndCondition == LeaderEndCondition.Free)
                {
                    var taggedRefs = itag.GetTaggedReferences();
                    if (taggedRefs != null && taggedRefs.Count > 0)
                        hostCenterPos = itag.GetLeaderEnd(taggedRefs[0]);
                }
            }
            else if (tagEl is RoomTag rt)
            {
                if (rt.IsOrphaned || rt.Room == null)
                    return null;
                hostElem = rt.Room;
                headPos = rt.TagHeadPosition;
                hasLeader = rt.HasLeader;
                try { tagText = rt.TagText; }
                catch (Autodesk.Revit.Exceptions.InvalidOperationException) { tagText = null; }
                famName = rt.RoomTagType?.FamilyName;
                typeName = rt.RoomTagType?.Name;
                if (hasLeader)
                    hostCenterPos = rt.LeaderEnd;
            }
            else if (tagEl is AreaTag atag)
            {
                if (atag.IsOrphaned || atag.Area == null)
                    return null;
                hostElem = atag.Area;
                headPos = atag.TagHeadPosition;
                hasLeader = atag.HasLeader;
                try { tagText = atag.TagText; }
                catch (Autodesk.Revit.Exceptions.InvalidOperationException) { tagText = null; }
                famName = atag.AreaTagType?.FamilyName;
                typeName = atag.AreaTagType?.Name;
                if (hasLeader)
                    hostCenterPos = atag.LeaderEnd;
            }
            else
            {
                return null;
            }

            if (headPos == null)
                return null;

            if (hostCenterPos == null)
            {
                if (hostElem.Location is LocationPoint lp)
                    hostCenterPos = lp.Point;
                else if (hostElem.Location is LocationCurve lc && lc.Curve != null)
                    hostCenterPos = lc.Curve.Evaluate(0.5, true);
                else
                {
                    var bb = hostElem.get_BoundingBox(frame.View) ?? hostElem.get_BoundingBox(null);
                    if (bb != null)
                        hostCenterPos = 0.5 * (bb.Min + bb.Max);
                }
            }

            string targetKey = ResolvePulledTargetSyncKey(hostElem, pulledElementSyncKeys, detailCurveSyncKeyById);
            if (string.IsNullOrEmpty(targetKey))
                return null;

            var (atU, atV) = frame.UnprojectPoint(headPos, ctx);
            object hostCenterVal = null;
            if (hostCenterPos != null)
            {
                var (hcU, hcV) = frame.UnprojectPoint(hostCenterPos, ctx);
                hostCenterVal = new List<object> { Math.Round(hcU, 4), Math.Round(hcV, 4) };
            }

            object tagTypeVal = (!string.IsNullOrWhiteSpace(famName) && !string.IsNullOrWhiteSpace(typeName))
                ? new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["family_name"] = famName,
                    ["type_name"] = typeName
                }
                : null;

            string tagKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                ? eTrack.SyncKey
                : $"revit/tag/{tagEl.UniqueId}";

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = tagKey,
                ["kind"] = "tag",
                ["view_key"] = viewSyncKey,
                ["target_key"] = targetKey,
                ["at"] = new List<object> { Math.Round(atU, 4), Math.Round(atV, 4) },
                ["host_center"] = hostCenterVal,
                ["leader"] = hasLeader,
                ["field"] = null,
                ["tag_type"] = tagTypeVal,
                ["measured_text"] = string.IsNullOrWhiteSpace(tagText) ? null : tagText.Trim(),
                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["unique_id"] = tagEl.UniqueId ?? string.Empty,
                    ["element_id"] = tagEl.Id.Value
                }
            };
        }

        private static Dictionary<string, object> PullDrawingSpot(
            Document doc,
            SpotDimension spot,
            TrackRecord eTrack,
            string viewSyncKey,
            DrawingViewFrame frame,
            CoordContext ctx,
            Dictionary<long, string> pulledElementSyncKeys,
            Dictionary<long, string> detailCurveSyncKeyById)
        {
            string spotKind = null;
            var styleType = spot.SpotDimensionType?.StyleType ?? spot.DimensionType?.StyleType;
            if (styleType == DimensionStyleType.SpotElevation) spotKind = "elevation";
            else if (styleType == DimensionStyleType.SpotCoordinate) spotKind = "coordinate";
            else if (styleType == DimensionStyleType.SpotSlope) spotKind = "slope";
            else if (spot.Category != null)
            {
                long catVal = spot.Category.Id.Value;
                if (catVal == (long)BuiltInCategory.OST_SpotElevations) spotKind = "elevation";
                else if (catVal == (long)BuiltInCategory.OST_SpotCoordinates) spotKind = "coordinate";
                else if (catVal == (long)BuiltInCategory.OST_SpotSlopes) spotKind = "slope";
            }

            if (string.IsNullOrEmpty(spotKind))
                return null;

            XYZ origin = spot.Origin;
            if (origin == null)
                return null;

            string targetKey = null;
            if (spot.References != null)
            {
                foreach (Reference r in spot.References)
                {
                    if (r == null || r.ElementId == null || r.ElementId == ElementId.InvalidElementId)
                        continue;
                    var hostEl = doc.GetElement(r.ElementId);
                    if (hostEl != null)
                    {
                        targetKey = ResolvePulledTargetSyncKey(hostEl, pulledElementSyncKeys, detailCurveSyncKeyById);
                        break;
                    }
                }
            }

            var (atU, atV) = frame.UnprojectPoint(origin, ctx);
            object bendVal = null;
            object endVal = null;

            // SpotSlope and ordinate spots throw if LeaderHasShoulder / LeaderShoulderPosition / TextPosition are read
            if (spotKind != "slope")
            {
                bool hasLeader = (spot.get_Parameter(BuiltInParameter.SPOT_DIM_LEADER)?.AsInteger() ?? 0) != 0;
                if (hasLeader)
                {
                    try
                    {
                        if (spot.LeaderHasShoulder)
                        {
                            var sh = spot.LeaderShoulderPosition;
                            if (sh != null)
                            {
                                var (bu, bv) = frame.UnprojectPoint(sh, ctx);
                                bendVal = new List<object> { Math.Round(bu, 4), Math.Round(bv, 4) };
                            }
                        }
                    }
                    catch (Autodesk.Revit.Exceptions.InvalidOperationException)
                    {
                        bendVal = null;
                    }

                    try
                    {
                        var txtPos = spot.TextPosition;
                        if (txtPos != null && txtPos.DistanceTo(origin) > 1e-4)
                        {
                            var (eu, ev) = frame.UnprojectPoint(txtPos, ctx);
                            endVal = new List<object> { Math.Round(eu, 4), Math.Round(ev, 4) };
                        }
                    }
                    catch (Autodesk.Revit.Exceptions.InvalidOperationException)
                    {
                        endVal = null;
                    }
                }
            }

            var measured = new Dictionary<string, object>(StringComparer.Ordinal);
            if (spotKind == "elevation")
            {
                measured["elevation"] = Math.Round((origin.Z - ctx.OriginFeet.Z) / ctx.ToFeetFactor, 4);
            }
            else if (spotKind == "coordinate")
            {
                measured["east"] = Math.Round(atU, 4);
                measured["north"] = Math.Round(atV, 4);
            }

            string spotValStr = ReadSpotDisplayValueString(spot, spotKind);
            if (!string.IsNullOrWhiteSpace(spotValStr))
                measured["value_string"] = spotValStr;

            string spotKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                ? eTrack.SyncKey
                : $"revit/spot/{spot.UniqueId}";

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = spotKey,
                ["kind"] = "spot",
                ["view_key"] = viewSyncKey,
                ["spot_kind"] = spotKind,
                ["target_key"] = targetKey,
                ["at"] = new List<object> { Math.Round(atU, 4), Math.Round(atV, 4) },
                ["end"] = endVal,
                ["bend"] = bendVal,
                ["type_name"] = string.IsNullOrWhiteSpace(spot.DimensionType?.Name) ? null : spot.DimensionType.Name,
                ["relative_to"] = null,
                ["measured"] = measured,
                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["unique_id"] = spot.UniqueId ?? string.Empty,
                    ["element_id"] = spot.Id.Value
                }
            };
        }

        private static string ReadSpotDisplayValueString(SpotDimension spot, string spotKind)
        {
            if (spot == null)
                return null;

            string ReadParam(BuiltInParameter bip)
            {
                try
                {
                    var p = spot.get_Parameter(bip);
                    if (p == null || !p.HasValue)
                        return null;
                    string s = p.AsValueString();
                    if (string.IsNullOrWhiteSpace(s))
                        s = p.AsString();
                    return string.IsNullOrWhiteSpace(s) ? null : s.Trim();
                }
                catch (Autodesk.Revit.Exceptions.ApplicationException)
                {
                    return null;
                }
            }

            string upper = ReadParam(BuiltInParameter.SPOT_ELEV_SINGLE_OR_UPPER_VALUE)
                ?? ReadParam(BuiltInParameter.SPOT_ELEV_TOP_VALUE);
            string lower = ReadParam(BuiltInParameter.SPOT_ELEV_LOWER_VALUE)
                ?? ReadParam(BuiltInParameter.SPOT_ELEV_BOT_VALUE);

            if (!string.IsNullOrEmpty(upper) && !string.IsNullOrEmpty(lower) &&
                !string.Equals(upper, lower, StringComparison.Ordinal))
            {
                return $"{upper} / {lower}";
            }

            if (!string.IsNullOrEmpty(upper))
                return upper;
            if (!string.IsNullOrEmpty(lower))
                return lower;

            try
            {
                return string.IsNullOrWhiteSpace(spot.ValueString) ? null : spot.ValueString.Trim();
            }
            catch (Autodesk.Revit.Exceptions.ApplicationException)
            {
                return null;
            }
        }

        private static Dictionary<string, object> PullDrawingDimension(
            Document doc,
            Dimension dim,
            TrackRecord eTrack,
            string viewSyncKey,
            DrawingViewFrame frame,
            CoordContext ctx,
            Dictionary<long, string> pulledElementSyncKeys,
            Dictionary<long, string> detailCurveSyncKeyById,
            out bool isUnsupportedShape)
        {
            isUnsupportedShape = false;

            // Skip sketch / internal / weak / constraint dimensions
            if (dim.Category == null || dim.DimensionType == null)
                return null;

            long catVal = dim.Category.Id.Value;
            if (catVal == (long)BuiltInCategory.OST_WeakDims ||
                catVal == (long)BuiltInCategory.OST_Constraints ||
                catVal == (long)BuiltInCategory.OST_IOS_GeoLocations)
            {
                return null;
            }

            if (dim.DimensionShape == DimensionShape.Angular ||
                dim.DimensionShape == DimensionShape.Radial ||
                dim.DimensionShape == DimensionShape.Diameter ||
                dim.DimensionShape == DimensionShape.ArcLength)
            {
                isUnsupportedShape = true;
                return null;
            }

            if (dim.DimensionShape != DimensionShape.Linear)
                return null;

            if (dim.References == null || dim.References.Size < 2)
                return null;

            if (!(dim.Curve is Line dimLine))
                return null;

            XYZ lineDir = dimLine.Direction.Normalize();
            XYZ planeRight = frame.GetPlaneRight(ctx);
            XYZ planeUp = frame.GetPlaneUp(ctx);
            double dotR = Math.Abs(lineDir.DotProduct(planeRight));
            double dotU = Math.Abs(lineDir.DotProduct(planeUp));

            string dimKind = "aligned";
            string orient = null;
            if (dotR > 0.999)
                orient = "horizontal";
            else if (dotU > 0.999)
                orient = "vertical";

            var refsOut = new List<object>(dim.References.Size);
            foreach (Reference r in dim.References)
            {
                if (r == null || r.ElementId == null || r.ElementId == ElementId.InvalidElementId)
                    return null;
                Element targetEl = doc.GetElement(r.ElementId);
                if (targetEl == null || !targetEl.IsValidObject)
                    return null;
                string targetKey = ResolvePulledTargetSyncKey(targetEl, pulledElementSyncKeys, detailCurveSyncKeyById);
                if (string.IsNullOrEmpty(targetKey))
                    return null;

                refsOut.Add(DimensionReferenceResolver.BuildPulledDimRef(
                    doc, targetEl, targetKey, r, frame, ctx, lineDir));
            }

            if (refsOut.Count < 2)
                return null;

            // Never access dim.Origin on multi-segment dimensions (NumberOfSegments > 0 throws InvalidOperationException)
            XYZ originPt = AssociativeAnnotationHelpers.ResolveDimensionOrigin(
                dim.NumberOfSegments,
                getSingleOrigin: () => dim.Origin,
                getFirstSegmentOrigin: () => dim.Segments?.get_Item(0)?.Origin,
                getCurveOrigin: () => dimLine.Origin);
            var (laU, laV) = frame.UnprojectPoint(originPt, ctx);

            var topLevelOverrides = new DimensionTextOverrides(
                string.Empty, string.Empty, string.Empty, string.Empty, string.Empty);
            List<Dictionary<string, object>> segmentTextsOut = null;
            bool equality = false;
            var measuredOut = new List<object>();

            if (dim.NumberOfSegments == 0)
            {
                topLevelOverrides = new DimensionTextOverrides(
                    dim.Prefix,
                    dim.Suffix,
                    dim.Above,
                    dim.Below,
                    dim.ValueOverride);
                if (dim.Value.HasValue)
                    measuredOut.Add(Math.Round(dim.Value.Value / ctx.ToFeetFactor, 4));
            }
            else
            {
                if (AssociativeAnnotationHelpers.ShouldReadAreSegmentsEqual(dim.NumberOfSegments))
                {
                    try
                    {
                        equality = dim.AreSegmentsEqual;
                    }
                    catch (Autodesk.Revit.Exceptions.InvalidOperationException)
                    {
                        equality = false;
                    }
                }
                var segOverrides = new List<DimensionTextOverrides>(dim.NumberOfSegments);
                foreach (DimensionSegment seg in dim.Segments)
                {
                    segOverrides.Add(new DimensionTextOverrides(
                        seg.Prefix,
                        seg.Suffix,
                        seg.Above,
                        seg.Below,
                        seg.ValueOverride));
                    if (seg.Value.HasValue)
                        measuredOut.Add(Math.Round(seg.Value.Value / ctx.ToFeetFactor, 4));
                }
                (topLevelOverrides, segmentTextsOut) =
                    AssociativeAnnotationHelpers.FormatPulledDimensionTextOverrides(segOverrides);
            }

            string dimKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                ? eTrack.SyncKey
                : $"revit/dimension/{dim.UniqueId}";

            var dimOut = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = dimKey,
                ["kind"] = "dimension",
                ["view_key"] = viewSyncKey,
                ["dim_kind"] = dimKind,
                ["orient"] = orient,
                ["refs"] = refsOut,
                ["line_at"] = new List<object> { Math.Round(laU, 4), Math.Round(laV, 4) },
                ["type_name"] = string.IsNullOrWhiteSpace(dim.DimensionType?.Name) ? null : dim.DimensionType.Name,
                ["prefix"] = topLevelOverrides.Prefix,
                ["suffix"] = topLevelOverrides.Suffix,
                ["above"] = topLevelOverrides.Above,
                ["below"] = topLevelOverrides.Below,
                ["replace"] = topLevelOverrides.ValueOverride,
                ["equality"] = equality,
                ["measured"] = measuredOut,
                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["unique_id"] = dim.UniqueId ?? string.Empty,
                    ["element_id"] = dim.Id.Value
                }
            };

            if (segmentTextsOut != null && segmentTextsOut.Count > 0)
            {
                dimOut["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["segment_texts"] = new List<object>(segmentTextsOut)
                };
            }

            return dimOut;
        }

        internal static string ResolveEmittedAnnotationRef(string candidateName, ISet<string> emittedNames)
        {
            if (string.IsNullOrWhiteSpace(candidateName) || emittedNames == null)
                return null;
            string trimmed = candidateName.Trim();
            return emittedNames.Contains(trimmed) ? trimmed : null;
        }

        internal static Dictionary<string, object> BuildPulledLineStyleDefinition(
            string name,
            int pen,
            object colorRgb,
            string candidatePatternName,
            ISet<string> emittedLinePatterns)
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "line_style",
                ["name"] = name,
                ["pen"] = pen < 1 ? 1 : pen,
                ["color_rgb"] = colorRgb,
                ["pattern"] = ResolveEmittedAnnotationRef(candidatePatternName, emittedLinePatterns)
            };
        }

        private static void CollectPulledAnnotationTypes(
            Document doc,
            Dictionary<string, TextNoteType> textTypes,
            Dictionary<string, Category> lineStyleCats,
            Dictionary<string, FilledRegionType> filledRegionTypes,
            List<object> outAnnotationTypes)
        {
            var referencedLinePatterns = new Dictionary<string, LinePatternElement>(StringComparer.OrdinalIgnoreCase);
            var referencedFillPatterns = new Dictionary<string, FillPatternElement>(StringComparer.OrdinalIgnoreCase);

            // 1. Inspect line styles for line_pattern dependencies
            foreach (var kv in lineStyleCats.OrderBy(x => x.Key, StringComparer.OrdinalIgnoreCase))
            {
                var cat = kv.Value;
                if (cat == null) continue;
                var lpId = cat.GetLinePatternId(GraphicsStyleType.Projection);
                if (lpId != null && lpId != ElementId.InvalidElementId && lpId != LinePatternElement.GetSolidPatternId())
                {
                    if (doc.GetElement(lpId) is LinePatternElement lpe && !string.IsNullOrEmpty(lpe.Name) &&
                        !string.Equals(lpe.Name, "Solid", StringComparison.OrdinalIgnoreCase))
                    {
                        referencedLinePatterns[lpe.Name] = lpe;
                    }
                }
            }

            // 2. Inspect filled region types for fill_pattern dependencies
            foreach (var kv in filledRegionTypes.OrderBy(x => x.Key, StringComparer.OrdinalIgnoreCase))
            {
                var frt = kv.Value;
                if (frt.ForegroundPatternId != null && frt.ForegroundPatternId != ElementId.InvalidElementId &&
                    doc.GetElement(frt.ForegroundPatternId) is FillPatternElement fgFpe && !string.IsNullOrEmpty(fgFpe.Name))
                {
                    referencedFillPatterns[fgFpe.Name] = fgFpe;
                }
                if (frt.BackgroundPatternId != null && frt.BackgroundPatternId != ElementId.InvalidElementId &&
                    doc.GetElement(frt.BackgroundPatternId) is FillPatternElement bgFpe && !string.IsNullOrEmpty(bgFpe.Name))
                {
                    referencedFillPatterns[bgFpe.Name] = bgFpe;
                }
            }

            // Emit line_patterns and track which names were actually emitted
            var emittedLinePatterns = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var kv in referencedLinePatterns.OrderBy(x => x.Key, StringComparer.OrdinalIgnoreCase))
            {
                var lp = kv.Value.GetLinePattern();
                if (lp == null) continue;
                var segsOut = new List<object>();
                foreach (var seg in lp.GetSegments())
                {
                    if (seg.Type == LinePatternSegmentType.Dot)
                        segsOut.Add("dot");
                    else if (seg.Type == LinePatternSegmentType.Dash)
                        segsOut.Add(new Dictionary<string, object>(StringComparer.Ordinal) { ["dash"] = Math.Round(seg.Length * ViewCoordProjector.MmPerFoot, 4) });
                    else if (seg.Type == LinePatternSegmentType.Space)
                        segsOut.Add(new Dictionary<string, object>(StringComparer.Ordinal) { ["space"] = Math.Round(seg.Length * ViewCoordProjector.MmPerFoot, 4) });
                }
                if (segsOut.Count == 0) continue;
                outAnnotationTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["kind"] = "line_pattern",
                    ["name"] = kv.Key,
                    ["segments"] = segsOut
                });
                emittedLinePatterns.Add(kv.Key);
            }

            // Emit line_styles (every referenced style gets a valid entry, even fallback styles without a Revit Category)
            foreach (var kv in lineStyleCats.OrderBy(x => x.Key, StringComparer.OrdinalIgnoreCase))
            {
                var cat = kv.Value;
                if (cat == null)
                {
                    outAnnotationTypes.Add(BuildPulledLineStyleDefinition(
                        kv.Key,
                        pen: 1,
                        colorRgb: new List<object> { 0, 0, 0 },
                        candidatePatternName: null,
                        emittedLinePatterns: emittedLinePatterns));
                    continue;
                }

                int pen = cat.GetLineWeight(GraphicsStyleType.Projection) ?? 1;
                var col = cat.LineColor;
                object colorVal = (col != null && col.IsValid)
                    ? new List<object> { (int)col.Red, (int)col.Green, (int)col.Blue }
                    : null;
                string patName = null;
                var lpId = cat.GetLinePatternId(GraphicsStyleType.Projection);
                if (lpId != null && lpId != ElementId.InvalidElementId && lpId != LinePatternElement.GetSolidPatternId())
                {
                    if (doc.GetElement(lpId) is LinePatternElement lpe && !string.Equals(lpe.Name, "Solid", StringComparison.OrdinalIgnoreCase))
                        patName = lpe.Name;
                }

                outAnnotationTypes.Add(BuildPulledLineStyleDefinition(
                    kv.Key, pen, colorVal, patName, emittedLinePatterns));
            }

            // Emit fill_patterns and track which names were actually emitted
            var emittedFillPatterns = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var kv in referencedFillPatterns.OrderBy(x => x.Key, StringComparer.OrdinalIgnoreCase))
            {
                var fp = kv.Value.GetFillPattern();
                if (fp == null) continue;
                var linesOut = new List<object>();
                if (!fp.IsSolidFill)
                {
                    foreach (var g in fp.GetFillGrids())
                    {
                        var dashesOut = new List<object>();
                        var segs = g.GetSegments();
                        if (segs != null)
                        {
                            for (int i = 0; i < segs.Count; i++)
                            {
                                double lenMm = Math.Round(segs[i] * ViewCoordProjector.MmPerFoot, 4);
                                // Even index = dash (>= 0), odd index = space (negative in IR)
                                dashesOut.Add(i % 2 == 1 ? -Math.Abs(lenMm) : Math.Abs(lenMm));
                            }
                        }
                        linesOut.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["angle_deg"] = Math.Round(g.Angle * (180.0 / Math.PI), 4),
                            ["origin"] = new List<object>
                            {
                                Math.Round(g.Origin.U * ViewCoordProjector.MmPerFoot, 4),
                                Math.Round(g.Origin.V * ViewCoordProjector.MmPerFoot, 4)
                            },
                            ["shift"] = Math.Round(g.Shift * ViewCoordProjector.MmPerFoot, 4),
                            ["spacing"] = Math.Round(Math.Max(0.01, g.Offset * ViewCoordProjector.MmPerFoot), 4),
                            ["dashes"] = dashesOut
                        });
                    }
                }
                outAnnotationTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["kind"] = "fill_pattern",
                    ["name"] = kv.Key,
                    ["target"] = fp.Target == FillPatternTarget.Model ? "model" : "drafting",
                    ["lines"] = linesOut
                });
                emittedFillPatterns.Add(kv.Key);
            }

            // Emit filled_regions (only referencing fill_pattern names that were actually emitted)
            foreach (var kv in filledRegionTypes.OrderBy(x => x.Key, StringComparer.OrdinalIgnoreCase))
            {
                var frt = kv.Value;
                string rawFgName = (frt.ForegroundPatternId != null && frt.ForegroundPatternId != ElementId.InvalidElementId)
                    ? (doc.GetElement(frt.ForegroundPatternId) as FillPatternElement)?.Name
                    : null;
                string rawBgName = (frt.BackgroundPatternId != null && frt.BackgroundPatternId != ElementId.InvalidElementId)
                    ? (doc.GetElement(frt.BackgroundPatternId) as FillPatternElement)?.Name
                    : null;
                string fgName = ResolveEmittedAnnotationRef(rawFgName, emittedFillPatterns);
                string bgName = ResolveEmittedAnnotationRef(rawBgName, emittedFillPatterns);
                object fgCol = (frt.ForegroundPatternColor != null && frt.ForegroundPatternColor.IsValid)
                    ? new List<object> { (int)frt.ForegroundPatternColor.Red, (int)frt.ForegroundPatternColor.Green, (int)frt.ForegroundPatternColor.Blue }
                    : null;
                object bgCol = (frt.BackgroundPatternColor != null && frt.BackgroundPatternColor.IsValid)
                    ? new List<object> { (int)frt.BackgroundPatternColor.Red, (int)frt.BackgroundPatternColor.Green, (int)frt.BackgroundPatternColor.Blue }
                    : null;

                outAnnotationTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["kind"] = "filled_region",
                    ["name"] = kv.Key,
                    ["foreground"] = fgName,
                    ["foreground_color_rgb"] = fgCol,
                    ["background"] = bgName,
                    ["background_color_rgb"] = bgCol,
                    ["masking"] = frt.IsMasking
                });
            }

            // Emit text types
            foreach (var kv in textTypes.OrderBy(x => x.Key, StringComparer.OrdinalIgnoreCase))
            {
                var tnt = kv.Value;
                string font = tnt.get_Parameter(BuiltInParameter.TEXT_FONT)?.AsString();
                double sizeFt = tnt.get_Parameter(BuiltInParameter.TEXT_SIZE)?.AsDouble() ?? (2.5 * ViewCoordProjector.FeetPerMm);
                bool bold = (tnt.get_Parameter(BuiltInParameter.TEXT_STYLE_BOLD)?.AsInteger() ?? 0) != 0;
                bool italic = (tnt.get_Parameter(BuiltInParameter.TEXT_STYLE_ITALIC)?.AsInteger() ?? 0) != 0;
                bool underline = (tnt.get_Parameter(BuiltInParameter.TEXT_STYLE_UNDERLINE)?.AsInteger() ?? 0) != 0;
                double wf = tnt.get_Parameter(BuiltInParameter.TEXT_WIDTH_SCALE)?.AsDouble() ?? 1.0;
                bool border = (tnt.get_Parameter(BuiltInParameter.TEXT_BOX_VISIBILITY)?.AsInteger() ?? 0) != 0;
                double borderOffFt = tnt.get_Parameter(BuiltInParameter.LEADER_OFFSET_SHEET)?.AsDouble() ?? 0.0;
                int rawColor = tnt.get_Parameter(BuiltInParameter.LINE_COLOR)?.AsInteger() ?? 0;
                int cr = rawColor & 0xFF;
                int cg = (rawColor >> 8) & 0xFF;
                int cb = (rawColor >> 16) & 0xFF;

                outAnnotationTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["kind"] = "text",
                    ["name"] = kv.Key,
                    ["font"] = string.IsNullOrWhiteSpace(font) ? null : font.Trim(),
                    ["size_mm"] = Math.Round(Math.Max(0.1, sizeFt * ViewCoordProjector.MmPerFoot), 4),
                    ["bold"] = bold,
                    ["italic"] = italic,
                    ["underline"] = underline,
                    ["width_factor"] = Math.Round(wf > 0 ? wf : 1.0, 4),
                    ["letter_spacing_mm"] = null,
                    ["color_rgb"] = new List<object> { cr, cg, cb },
                    ["border"] = border,
                    ["border_offset_mm"] = Math.Round(Math.Max(0.0, borderOffFt * ViewCoordProjector.MmPerFoot), 4),
                    ["border_pen"] = null
                });
            }
        }
    }
}
