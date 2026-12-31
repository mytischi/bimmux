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
    }
}
