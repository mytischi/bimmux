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
        private static TrackRecord TryAdoptByElementId(
            Document doc,
            Dictionary<string, object> el,
            string syncKey,
            string kind,
            HashSet<string> trackedUniqueIds)
        {
            long? elId = BaselineDiffHelper.ExtractElementId(el);
            if (!elId.HasValue || elId.Value <= 0)
                return null;

            Element candidate = null;
            try { candidate = doc.GetElement(new ElementId(elId.Value)); } catch { }
            if (candidate == null || !IsElementAlive(doc, candidate))
                return null;
            if (!string.IsNullOrEmpty(candidate.UniqueId) && trackedUniqueIds.Contains(candidate.UniqueId))
                return null;
            if (!IsRevitElementCompatibleWithIrKind(candidate, kind))
                return null;

            bool hadPriorTrack = ElementTracker.TryRead(candidate) != null;
            string existingOwner = ElementTracker.TryReadOriginOwner(candidate);
            string originOwner = hadPriorTrack
                ? existingOwner
                : ElementTracker.ResolveEffectiveOriginOwner(existingOwner, ElementTracker.OriginOwnerAdoptedNative);

            return new TrackRecord
            {
                SyncKey = syncKey,
                SourceId = string.Empty,
                ContentHash = string.Empty,
                OriginOwner = originOwner,
                ElementId = candidate.Id.Value,
                UniqueId = candidate.UniqueId ?? string.Empty,
                Element = candidate
            };
        }

        private static TrackRecord TryResolveBaselineTrackedRecord(
            Document doc,
            BaselineElementDiff bdiff,
            string kind,
            Dictionary<string, TrackRecord> tracked,
            HashSet<string> claimedUidsThisRun)
        {
            if (doc == null || bdiff == null || tracked == null || tracked.Count == 0)
                return null;

            TrackRecord candidate = null;
            if (!string.IsNullOrEmpty(bdiff.BaselineSyncKey) &&
                tracked.TryGetValue(bdiff.BaselineSyncKey, out var byKey) &&
                byKey != null)
            {
                candidate = byKey;
            }

            if (candidate == null && !string.IsNullOrEmpty(bdiff.BaselineUniqueId))
            {
                foreach (var rec in tracked.Values)
                {
                    if (rec != null && string.Equals(rec.UniqueId, bdiff.BaselineUniqueId, StringComparison.Ordinal))
                    {
                        candidate = rec;
                        break;
                    }
                }
            }

            if (candidate == null && bdiff.BaselineElementId.HasValue && bdiff.BaselineElementId.Value > 0)
            {
                long targetId = bdiff.BaselineElementId.Value;
                foreach (var rec in tracked.Values)
                {
                    if (rec != null && rec.ElementId == targetId)
                    {
                        candidate = rec;
                        break;
                    }
                }
            }

            if (candidate == null)
                return null;

            bool alive = IsElementAlive(doc, candidate.Element);
            bool catOk = alive && IsRevitElementCompatibleWithIrKind(candidate.Element, kind);
            if (!BaselineDiffHelper.CanRekeyBaselineTrackedElement(
                hasDirectSyncKeyMatch: false,
                matchedRecordAlive: alive,
                categoryCompatible: catOk,
                candidateUniqueId: candidate.UniqueId,
                claimedUidsThisRun: claimedUidsThisRun))
            {
                return null;
            }

            return candidate;
        }

        private static Element TryResolveBaselineRevitElement(
            Document doc,
            string uniqueId,
            long? elementId,
            string syncKey,
            Dictionary<string, TrackRecord> tracked,
            string altSyncKey = null)
        {
            if (doc == null) return null;

            if (!string.IsNullOrWhiteSpace(uniqueId))
            {
                try
                {
                    var byUid = doc.GetElement(uniqueId.Trim());
                    if (byUid != null && IsElementAlive(doc, byUid))
                        return byUid;
                }
                catch { }
            }

            if (elementId.HasValue && elementId.Value > 0)
            {
                try
                {
                    var byId = doc.GetElement(new ElementId(elementId.Value));
                    if (byId != null && IsElementAlive(doc, byId))
                        return byId;
                }
                catch { }
            }

            if (tracked != null)
            {
                if (!string.IsNullOrEmpty(syncKey) && tracked.TryGetValue(syncKey, out var tr) && IsElementAlive(doc, tr?.Element))
                    return tr.Element;
                if (!string.IsNullOrEmpty(altSyncKey) && tracked.TryGetValue(altSyncKey, out var trAlt) && IsElementAlive(doc, trAlt?.Element))
                    return trAlt.Element;
            }

            return null;
        }

        public static Dictionary<string, object> Plan(
            Document doc,
            Dictionary<string, object> ir,
            bool prune,
            bool fallbackTypes,
            bool applyAnnotations,
            IList<string> onlyPatterns = null,
            IList<string> unmatchedIrOnlyPatterns = null,
            string sharedParamsPath = null,
            string familyPolicy = NativeFamilyPolicyHelper.PolicyExisting,
            Dictionary<string, object> baselineIr = null,
            IList<string> explicitDeleteKeys = null,
            bool keepExistingLevels = false)
        {
            ValidateSchemaVersion(ir);
            string normalizedFamilyPolicy = NativeFamilyPolicyHelper.NormalizePolicyOrThrow(familyPolicy);
            var elements = ExtractElements(ir);
            var sortedElements = SortElementsTopologically(elements);
            var sourceObj = JsonCodec.GetObject(ir, "source");
            var sourceId = JsonCodec.GetString(sourceObj, "id", string.Empty) ?? string.Empty;

            var planWarnings = new List<Dictionary<string, object>>();
            var tracked = ElementTracker.ScanTrackedElements(doc, planWarnings);
            ValidateOnlyPatternsAgainstTracked(unmatchedIrOnlyPatterns, tracked, sourceId);
            var sharedParamFile = SharedParameterFile.LoadFromPath(sharedParamsPath);
            var sharedParamSession = sharedParamFile != null ? new SharedParamSession(sharedParamFile, doc) : null;
            var existingLevels = new HashSet<string>(
                new FilteredElementCollector(doc).OfClass(typeof(Level)).Cast<Level>().Select(l => l.Name),
                StringComparer.OrdinalIgnoreCase);
            var pendingFamilies = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var el in elements)
            {
                var elKind = JsonCodec.GetString(el, "kind");
                if (string.Equals(elKind, "level", StringComparison.OrdinalIgnoreCase))
                {
                    var lvlName = JsonCodec.GetString(el, "name");
                    if (!string.IsNullOrEmpty(lvlName)) existingLevels.Add(lvlName);
                    var sk = JsonCodec.GetString(el, "sync_key");
                    if (!string.IsNullOrEmpty(sk)) existingLevels.Add(sk);
                }
            }

            var wallTypes = new HashSet<string>(new FilteredElementCollector(doc).OfClass(typeof(WallType)).Cast<WallType>().Select(t => t.Name), StringComparer.OrdinalIgnoreCase);
            var floorTypeObjs = new FilteredElementCollector(doc).OfClass(typeof(FloorType)).Cast<FloorType>().ToList();
            var floorTypes = new HashSet<string>(floorTypeObjs.Select(t => t.Name), StringComparer.OrdinalIgnoreCase);
            bool hasCompoundFloorSeed = floorTypeObjs.Any(t => t.GetCompoundStructure() != null);
            var ceilingTypes = new HashSet<string>(new FilteredElementCollector(doc).OfClass(typeof(CeilingType)).Cast<CeilingType>().Select(t => t.Name), StringComparer.OrdinalIgnoreCase);
            var roofTypes = new HashSet<string>(new FilteredElementCollector(doc).OfClass(typeof(RoofType)).Cast<RoofType>().Select(t => t.Name), StringComparer.OrdinalIgnoreCase);
            var toposolidTypeObjs = new FilteredElementCollector(doc).OfClass(typeof(ToposolidType)).Cast<ToposolidType>().ToList();
            var toposolidTypes = new HashSet<string>(toposolidTypeObjs.Select(t => t.Name), StringComparer.OrdinalIgnoreCase);
            bool hasToposolidSeed = toposolidTypeObjs.Any(t => t.GetCompoundStructure() != null);
            var stairsTypes = new HashSet<string>(new FilteredElementCollector(doc).OfClass(typeof(StairsType)).Cast<StairsType>().Select(t => t.Name), StringComparer.OrdinalIgnoreCase);
            var railingTypes = new HashSet<string>(new FilteredElementCollector(doc).OfClass(typeof(RailingType)).Cast<RailingType>().Select(t => t.Name), StringComparer.OrdinalIgnoreCase);
            var pipeTypes = new HashSet<string>(new FilteredElementCollector(doc).OfClass(typeof(PipeType)).Cast<PipeType>().Select(t => t.Name), StringComparer.OrdinalIgnoreCase);
            var ductTypes = new HashSet<string>(new FilteredElementCollector(doc).OfClass(typeof(DuctType)).Cast<DuctType>().Select(t => t.Name), StringComparer.OrdinalIgnoreCase);
            var cableTrayTypes = new HashSet<string>(new FilteredElementCollector(doc).OfClass(typeof(CableTrayType)).Cast<CableTrayType>().Select(t => t.Name), StringComparer.OrdinalIgnoreCase);
            var conduitTypes = new HashSet<string>(new FilteredElementCollector(doc).OfClass(typeof(ConduitType)).Cast<ConduitType>().Select(t => t.Name), StringComparer.OrdinalIgnoreCase);
            var famSymbols = new FilteredElementCollector(doc).OfClass(typeof(FamilySymbol)).Cast<FamilySymbol>().ToList();

            // IR v0.3 Pass-0 awareness: count pending system_types[] and family_definitions[] as available in Plan
            var unsupportedRailingTypes = RailingPatternHelper.CollectUnsupportedRailingTypeWarnings(ir, planWarnings);
            if (ir.TryGetValue("system_types", out var sysPlanObj) && sysPlanObj is IList<object> sysPlanList)
            {
                foreach (var st in sysPlanList.OfType<Dictionary<string, object>>())
                {
                    var stKind = (JsonCodec.GetString(st, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                    var stName = JsonCodec.GetString(st, "name")?.Trim();
                    if (string.IsNullOrEmpty(stName)) continue;
                    if (stKind == "wall") wallTypes.Add(stName);
                    else if (stKind == "floor") floorTypes.Add(stName);
                    else if (stKind == "ceiling") ceilingTypes.Add(stName);
                    else if (stKind == "roof") roofTypes.Add(stName);
                    else if (stKind == "toposolid") toposolidTypes.Add(stName);
                    else if (stKind == "railing" && !unsupportedRailingTypes.Contains(stName) && BimBuilder.TryParseRailingSystemTypeSpec(st, out _))
                        railingTypes.Add(stName);
                }
            }

            var planCtx = new CoordContext(doc, ir);
            double planUnitsToMm = planCtx.ToFeet(1.0) * 304.8;

            var loadedFamiliesByName = new Dictionary<string, Family>(StringComparer.OrdinalIgnoreCase);
            foreach (var f in new FilteredElementCollector(doc).OfClass(typeof(Family)).Cast<Family>())
            {
                if (!string.IsNullOrEmpty(f.Name) && !loadedFamiliesByName.ContainsKey(f.Name))
                    loadedFamiliesByName[f.Name] = f;
            }

            Family LookupLoadedFamily(IEnumerable<string> candidateNames)
            {
                foreach (var cname in candidateNames)
                {
                    if (loadedFamiliesByName.TryGetValue(cname, out var found))
                        return found;
                }
                return null;
            }

            var familyPlan = new List<object>();
            var familyActions = new List<object>();
            var pendingFamilyRefs = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var blockedFamilyRefs = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var blockedFamilyNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var seenFamilyActionNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            void RecordPlanBlockedFamily(string famRef, IEnumerable<string> names)
            {
                if (!string.IsNullOrWhiteSpace(famRef))
                    blockedFamilyRefs.Add(famRef.Trim());
                if (names != null)
                {
                    foreach (var n in names)
                    {
                        if (string.IsNullOrWhiteSpace(n)) continue;
                        string trimmed = n.Trim();
                        blockedFamilyNames.Add(trimmed);
                        string sanitized = BimBuilder.SanitizeFamilyName(trimmed);
                        if (!string.IsNullOrEmpty(sanitized))
                            blockedFamilyNames.Add(sanitized);
                    }
                }
            }

            if (ir.TryGetValue("family_definitions", out var famPlanObj) && famPlanObj is IList<object> famPlanList)
            {
                string revitVer = doc?.Application?.VersionNumber ?? "2024";
                foreach (var fd in BimBuilder.SortFamilyDefinitionsTopologically(famPlanList.OfType<Dictionary<string, object>>().ToList()))
                {
                    var fk = JsonCodec.GetString(fd, "key", string.Empty)?.Trim() ?? string.Empty;
                    var fn = JsonCodec.GetString(fd, "name")?.Trim() ?? fk;
                    var famSanitized = BimBuilder.SanitizeFamilyName(fn);
                    var resolve = JsonCodec.GetObject(fd, "resolve");
                    var tf = JsonCodec.GetString(resolve, "target_family");
                    var lp = JsonCodec.GetString(resolve, "library_path");
                    string resolvedLp = !string.IsNullOrWhiteSpace(lp) ? Environment.ExpandEnvironmentVariables(lp.Trim()) : null;
                    string defHash = BimBuilder.ComputeFamilyDefinitionHash(fd);
                    string cachePath = BimBuilder.ResolveRfaCachePath(revitVer, defHash);
                    bool explicitLibraryLoaded = !string.IsNullOrWhiteSpace(tf) && loadedFamiliesByName.ContainsKey(tf.Trim());
                    bool hasLib = !string.IsNullOrWhiteSpace(resolvedLp) && System.IO.File.Exists(resolvedLp);
                    bool hasCache = System.IO.File.Exists(cachePath);

                    var candidateNames = NativeFamilyPolicyHelper.CollectCandidateFamilyNames(fn, famSanitized, tf, resolvedLp);
                    Family existingLoadedFam = LookupLoadedFamily(candidateNames);

                    string storedHash = existingLoadedFam != null ? ElementTracker.TryRead(existingLoadedFam)?.ContentHash : null;
                    bool isOwned = existingLoadedFam != null && BimBuilder.IsBimmuxOwnedFamily(doc, existingLoadedFam);
                    var policyDecision = explicitLibraryLoaded
                        ? new FamilyPolicyDecision
                        {
                            Policy = normalizedFamilyPolicy,
                            Action = NativeFamilyPolicyHelper.ActionReuseNative,
                            AllowCompileAndLoad = false,
                            ReuseExisting = true
                        }
                        : NativeFamilyPolicyHelper.EvaluateFamilyPolicy(
                            normalizedFamilyPolicy,
                            existingLoadedFam != null,
                            isOwned,
                            fd,
                            storedHash);

                    int instanceCount = NativeFamilyPolicyHelper.CountFamilyDefinitionInstances(elements, fk, fn, tf);
                    FamilyGeometryDiff bboxDiff = null;
                    bool? unchangedOwned = null;

                    if (policyDecision.Action == NativeFamilyPolicyHelper.ActionReuseNative && existingLoadedFam != null)
                    {
                        var existingBounds = BimBuilder.TryReadRevitFamilyBoundsMm(doc, existingLoadedFam, BimBuilder.ExtractFirstIrFamilyTypeName(fd));
                        var incomingBounds = NativeFamilyPolicyHelper.TryExtractIncomingFamilyBoundsMm(fd, planUnitsToMm);
                        bboxDiff = NativeFamilyPolicyHelper.CompareFamilyBounds(existingBounds, incomingBounds);
                        if (bboxDiff != null && bboxDiff.ExceedsTolerance)
                        {
                            planWarnings.Add(NativeFamilyPolicyHelper.BuildGeometryDiffWarning(fk, existingLoadedFam.Name, bboxDiff));
                        }
                    }
                    else if (policyDecision.Action == NativeFamilyPolicyHelper.ActionBlockedNative)
                    {
                        var allBlockedNames = new List<string>(candidateNames);
                        if (existingLoadedFam != null) allBlockedNames.Add(existingLoadedFam.Name);
                        RecordPlanBlockedFamily(fk, allBlockedNames);
                        planWarnings.Add(NativeFamilyPolicyHelper.BuildNativeCollisionWarning(fk, existingLoadedFam?.Name ?? famSanitized));
                    }
                    else if (policyDecision.Action == NativeFamilyPolicyHelper.ActionReplaceNative)
                    {
                        planWarnings.Add(NativeFamilyPolicyHelper.BuildNativeReplaceWarning(fk, existingLoadedFam?.Name ?? famSanitized, isPlan: true));
                    }
                    else if (policyDecision.Action == NativeFamilyPolicyHelper.ActionUpdateOwned)
                    {
                        unchangedOwned = BimBuilder.DoesTrackedFamilyHashMatch(storedHash, defHash);
                    }

                    if (policyDecision.Action != NativeFamilyPolicyHelper.ActionBlockedNative)
                    {
                        if (!string.IsNullOrEmpty(fk)) pendingFamilyRefs.Add(fk);
                        foreach (var cname in candidateNames)
                            pendingFamilies.Add(cname);
                    }

                    string displayFamName = existingLoadedFam?.Name ?? famSanitized;
                    var famCatCheck = FamilyCategoryHelper.CheckLoadableFamilyCategory(JsonCodec.GetString(fd, "category", FamilyCategoryHelper.FallbackGenericModel));
                    if (!famCatCheck.IsAssignable &&
                        policyDecision.Action != NativeFamilyPolicyHelper.ActionBlockedNative &&
                        policyDecision.Action != NativeFamilyPolicyHelper.ActionReuseNative)
                        planWarnings.Add(FamilyCategoryHelper.BuildCategoryNotAssignableWarning(fk, displayFamName, famCatCheck, "plan_family_category"));
                    seenFamilyActionNames.Add(displayFamName);
                    familyActions.Add(NativeFamilyPolicyHelper.BuildFamilyActionEntry(
                        displayFamName,
                        fk,
                        policyDecision.Action,
                        instanceCount,
                        bboxDiff,
                        normalizedFamilyPolicy,
                        unchangedOwned));

                    familyPlan.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["key"] = fk,
                        ["name"] = fn,
                        ["tier"] = BimBuilder.PlanFamilyResolutionTier(fd, explicitLibraryLoaded, hasLib, hasCache),
                        ["action"] = policyDecision.Action,
                        ["hash"] = defHash
                    });
                }
            }

            // Also evaluate inline kind="component_family" elements against the same native family protection policy
            foreach (var compEl in elements.Where(e => string.Equals(JsonCodec.GetString(e, "kind"), "component_family", StringComparison.OrdinalIgnoreCase)))
            {
                string compSk = JsonCodec.GetString(compEl, "sync_key", string.Empty) ?? string.Empty;
                string rawFn = JsonCodec.GetString(compEl, "family_name") ?? JsonCodec.GetString(compEl, "name") ?? compSk;
                string famSanitized = BimBuilder.SanitizeFamilyName(rawFn);
                var compCandidates = NativeFamilyPolicyHelper.CollectCandidateFamilyNames(rawFn, famSanitized);
                Family existingLoadedFam = LookupLoadedFamily(compCandidates);

                string storedHash = existingLoadedFam != null ? ElementTracker.TryRead(existingLoadedFam)?.ContentHash : null;
                bool isOwned = existingLoadedFam != null && BimBuilder.IsBimmuxOwnedFamily(doc, existingLoadedFam);
                var policyDecision = NativeFamilyPolicyHelper.EvaluateFamilyPolicy(
                    normalizedFamilyPolicy,
                    existingLoadedFam != null,
                    isOwned,
                    def: null,
                    existingTrackedHash: storedHash);

                FamilyGeometryDiff bboxDiff = null;
                if (policyDecision.Action == NativeFamilyPolicyHelper.ActionReuseNative && existingLoadedFam != null)
                {
                    var existingBounds = BimBuilder.TryReadRevitFamilyBoundsMm(doc, existingLoadedFam, JsonCodec.GetString(compEl, "type_name")?.Trim());
                    var incomingBounds = NativeFamilyPolicyHelper.TryExtractElementBoundsMm(compEl, planUnitsToMm);
                    bboxDiff = NativeFamilyPolicyHelper.CompareFamilyBounds(existingBounds, incomingBounds);
                    if (bboxDiff != null && bboxDiff.ExceedsTolerance)
                        planWarnings.Add(NativeFamilyPolicyHelper.BuildGeometryDiffWarning(compSk, existingLoadedFam.Name, bboxDiff));
                }
                else if (policyDecision.Action == NativeFamilyPolicyHelper.ActionBlockedNative)
                {
                    var allBlockedNames = new List<string>(compCandidates);
                    if (existingLoadedFam != null) allBlockedNames.Add(existingLoadedFam.Name);
                    RecordPlanBlockedFamily(null, allBlockedNames);
                    planWarnings.Add(NativeFamilyPolicyHelper.BuildNativeCollisionWarning(compSk, existingLoadedFam?.Name ?? famSanitized));
                }
                else if (policyDecision.Action == NativeFamilyPolicyHelper.ActionReplaceNative)
                {
                    planWarnings.Add(NativeFamilyPolicyHelper.BuildNativeReplaceWarning(compSk, existingLoadedFam?.Name ?? famSanitized, isPlan: true));
                }

                if (policyDecision.Action != NativeFamilyPolicyHelper.ActionBlockedNative)
                {
                    foreach (var cname in compCandidates)
                        pendingFamilies.Add(cname);
                }

                string displayFamName = existingLoadedFam?.Name ?? famSanitized;
                var compCatCheck = FamilyCategoryHelper.CheckLoadableFamilyCategory(JsonCodec.GetString(compEl, "category", FamilyCategoryHelper.FallbackGenericModel));
                if (!compCatCheck.IsAssignable &&
                    policyDecision.Action != NativeFamilyPolicyHelper.ActionBlockedNative &&
                    policyDecision.Action != NativeFamilyPolicyHelper.ActionReuseNative)
                    planWarnings.Add(FamilyCategoryHelper.BuildCategoryNotAssignableWarning(compSk, displayFamName, compCatCheck, "plan_family_category"));
                if (!string.IsNullOrEmpty(displayFamName) && seenFamilyActionNames.Add(displayFamName))
                {
                    int compCount = elements.Count(e =>
                    {
                        string ek = JsonCodec.GetString(e, "kind");
                        if (!string.Equals(ek, "component_family", StringComparison.OrdinalIgnoreCase))
                            return false;
                        string efn = JsonCodec.GetString(e, "family_name") ?? JsonCodec.GetString(e, "name") ?? JsonCodec.GetString(e, "sync_key");
                        return string.Equals(BimBuilder.SanitizeFamilyName(efn ?? string.Empty), famSanitized, StringComparison.OrdinalIgnoreCase);
                    });
                    familyActions.Add(NativeFamilyPolicyHelper.BuildFamilyActionEntry(
                        displayFamName,
                        compSk,
                        policyDecision.Action,
                        compCount,
                        bboxDiff,
                        normalizedFamilyPolicy));
                }
            }

            var changes = new List<object>();
            var missingTypes = new List<object>();
            var missingLevels = new List<string>();
            var conflicts = new List<object>();
            var basePointInfoPlan = PipeServer.ReadProjectBasePointInfo(doc);
            var bpWarnPlan = BuildBasePointShiftWarning(basePointInfoPlan, planCtx.OriginMode);
            if (bpWarnPlan != null)
                planWarnings.Add(bpWarnPlan);

            var levelsByNamePlan = new Dictionary<string, Level>(StringComparer.OrdinalIgnoreCase);
            var revitLevelElevMmByName = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase);
            var revitLevelElevMmBySyncKey = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase);
            var monitoredByNamePlan = new Dictionary<string, bool>(StringComparer.OrdinalIgnoreCase);
            var monitoredLinkIdsByLevelId = new Dictionary<long, List<long>>();
            foreach (var lvl in new FilteredElementCollector(doc).OfClass(typeof(Level)).Cast<Level>())
            {
                double elevMm = lvl.ProjectElevation * 304.8;
                bool isMon = BimBuilder.IsMonitoredLevel(lvl, out var monLinkIds);
                if (isMon)
                    monitoredLinkIdsByLevelId[lvl.Id.Value] = monLinkIds;
                if (!string.IsNullOrEmpty(lvl.Name) && !levelsByNamePlan.ContainsKey(lvl.Name))
                {
                    levelsByNamePlan[lvl.Name] = lvl;
                    revitLevelElevMmByName[lvl.Name] = elevMm;
                    monitoredByNamePlan[lvl.Name] = isMon;
                }
            }
            foreach (var kv in tracked)
            {
                if (kv.Value?.Element is Level trLvl && trLvl.IsValidObject)
                    revitLevelElevMmBySyncKey[kv.Key] = trLvl.ProjectElevation * 304.8;
            }

            // ARC-249: Compute per-level deltas and compensate dependent element offsets when --keep-existing-levels is active
            LevelCompensationResult levelCompensationPlan = null;
            if (keepExistingLevels)
            {
                var levelDeltasMm = BaselineDiffHelper.ComputeLevelDeltasMm(
                    sortedElements,
                    revitLevelElevMmByName,
                    revitLevelElevMmBySyncKey,
                    monitoredByNamePlan,
                    planUnitsToMm,
                    planCtx.OriginFeet.Z * 304.8,
                    out var deltaInfos);
                levelCompensationPlan = BaselineDiffHelper.CompensateLevelDeltas(
                    sortedElements,
                    levelDeltasMm,
                    planUnitsToMm,
                    deltaInfos);
                sortedElements = levelCompensationPlan.CompensatedElements;
            }

            // ARC-243: Optional baseline diff (4-tier matching, field-level change detection, omitted/lossy protection)
            BaselineDiffResult baselineDiff = null;
            if (baselineIr != null)
            {
                var baselineElements = ExtractElements(baselineIr);
                double baselineUnitsToMm = BaselineDiffHelper.UnitsToMm(JsonCodec.GetString(baselineIr, "units", "mm"));
                baselineDiff = BaselineDiffHelper.ComputeDiff(
                    sortedElements,
                    baselineElements,
                    explicitDeleteKeys,
                    incomingUnitsToMm: planUnitsToMm,
                    baselineUnitsToMm: baselineUnitsToMm,
                    applyAnnotations: applyAnnotations,
                    keepExistingLevels: keepExistingLevels);
                foreach (var bw in baselineDiff.Warnings)
                    planWarnings.Add(bw);
            }

            var irLevelsForShift = new List<(string Name, double TargetInternalZMm)>();
            foreach (var el in elements)
            {
                if (string.Equals(JsonCodec.GetString(el, "kind"), "level", StringComparison.OrdinalIgnoreCase))
                {
                    string ln = JsonCodec.GetString(el, "name")?.Trim();
                    if (!string.IsNullOrEmpty(ln) && el.TryGetValue("elevation", out var evObj) && evObj != null)
                    {
                        try
                        {
                            double zMm = (planCtx.ToFeet(Convert.ToDouble(evObj)) + planCtx.OriginFeet.Z) * 304.8;
                            irLevelsForShift.Add((ln, zMm));
                        }
                        catch { }
                    }
                }
            }
            double pbpZMmPlan = basePointInfoPlan != null ? Convert.ToDouble(basePointInfoPlan["z_mm"]) : 0.0;
            var levelShiftWarn = DetectConstantLevelElevationShiftWarning(irLevelsForShift, revitLevelElevMmByName, planCtx.OriginMode, pbpZMmPlan);
            if (levelShiftWarn != null)
                planWarnings.Add(levelShiftWarn);
            var seenKeys = new HashSet<string>(StringComparer.Ordinal);
            var seenElementIds = new HashSet<long>();
            var warnedMonitoredLevelKeys = new HashSet<string>(StringComparer.Ordinal);

            if (baselineDiff != null)
            {
                // Protect unchanged and non-authorized removed baseline elements from accidental prune deletion
                foreach (var unch in baselineDiff.Unchanged)
                {
                    var liveUnch = TryResolveBaselineRevitElement(doc, unch.BaselineUniqueId, unch.BaselineElementId, unch.SyncKey, tracked, unch.BaselineSyncKey);
                    if (liveUnch != null)
                        seenElementIds.Add(liveUnch.Id.Value);
                    else if (unch.BaselineElementId.HasValue && unch.BaselineElementId.Value > 0)
                        seenElementIds.Add(unch.BaselineElementId.Value);
                }
                foreach (var rem in baselineDiff.Removed)
                {
                    if (rem.WillDelete) continue;
                    var liveRem = TryResolveBaselineRevitElement(doc, rem.UniqueId, rem.ElementId, rem.SyncKey, tracked);
                    if (liveRem != null)
                        seenElementIds.Add(liveRem.Id.Value);
                    else if (rem.ElementId.HasValue && rem.ElementId.Value > 0)
                        seenElementIds.Add(rem.ElementId.Value);
                }
            }

            var sharedParamPlan = sharedParamSession != null
                ? BimBuilder.PlanSharedParametersForIr(doc, ir, sortedElements, sharedParamSession, tracked, applyAnnotations, onlyPatterns, famSymbols)
                : new BindingPlanResult();
            foreach (var spWarn in sharedParamPlan.Warnings)
                planWarnings.Add(spWarn);

            double planDocUnitsToFeet = planCtx.ToFeet(1.0);
            var claimedCellsByWallPlan = BimBuilder.CollectCurtainInsertCellsByWall(sortedElements);
            int createCount = 0, updateCount = 0, adoptCount = 0, noopCount = 0, deleteCount = 0;
            var trackedUniqueIdsPlan = new HashSet<string>(
                tracked.Values.Where(v => !string.IsNullOrEmpty(v.UniqueId)).Select(v => v.UniqueId),
                StringComparer.Ordinal);
            var claimedBaselineUidsPlan = new HashSet<string>(StringComparer.Ordinal);

            void RecordMonitoredLevelProtectionPlan(string levelSyncKey, Level lvl, double irElevMm)
            {
                if (lvl == null || !lvl.IsValidObject) return;
                double revitElevMm = lvl.ProjectElevation * 304.8;
                double deltaMm = irElevMm - revitElevMm;
                bool isMon = monitoredLinkIdsByLevelId.TryGetValue(lvl.Id.Value, out var monIds);
                if (!isMon)
                    isMon = BimBuilder.IsMonitoredLevel(lvl, out monIds);
                if (!BaselineDiffHelper.ShouldProtectMonitoredLevelElevation(isMon, monIds?.Count ?? 0, deltaMm))
                    return;
                if (!warnedMonitoredLevelKeys.Add(levelSyncKey + "#" + lvl.Id.Value))
                    return;

                var warn = BaselineDiffHelper.BuildMonitoredLevelProtectedWarning(
                    levelSyncKey,
                    lvl.Name ?? string.Empty,
                    lvl.Id.Value,
                    irElevMm,
                    revitElevMm,
                    monIds,
                    compensatedByKeepExistingLevels: keepExistingLevels);
                planWarnings.Add(warn);

                if (!keepExistingLevels)
                {
                    conflicts.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["sync_key"] = levelSyncKey,
                        ["kind"] = "level",
                        ["code"] = BaselineDiffHelper.CodeMonitoredLevelProtected,
                        ["message"] = warn["message"],
                        ["hint"] = warn["hint"],
                        ["context"] = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["level_name"] = lvl.Name ?? string.Empty,
                            ["element_id"] = lvl.Id.Value,
                            ["ir_elevation_mm"] = warn["ir_elevation_mm"],
                            ["revit_elevation_mm"] = warn["revit_elevation_mm"],
                            ["delta_z_mm"] = warn["delta_z_mm"]
                        }
                    });
                }
            }

            for (int elIdx = 0; elIdx < sortedElements.Count; elIdx++)
            {
                var rawEl = sortedElements[elIdx];
                var bdiff = baselineDiff?.GetForIncomingIndex(elIdx);
                var el = (bdiff != null && bdiff.Status == BaselineDiffHelper.StatusChanged && bdiff.ProtectedElement != null)
                    ? bdiff.ProtectedElement
                    : rawEl;
                var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
                var kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).ToLowerInvariant();
                var hashes = ElementTracker.ComputeHashes(el, includeAnnotationWriteParams: applyAnnotations);
                seenKeys.Add(syncKey);

                // ARC-243: Unchanged baseline elements are skipped completely without touching Revit
                if (bdiff != null && bdiff.Status == BaselineDiffHelper.StatusUnchanged)
                {
                    var liveUnch = TryResolveBaselineRevitElement(doc, bdiff.BaselineUniqueId, bdiff.BaselineElementId, syncKey, tracked, bdiff.BaselineSyncKey);
                    long? unchId = liveUnch != null ? liveUnch.Id.Value : bdiff.BaselineElementId;
                    if (unchId.HasValue && unchId.Value > 0)
                        seenElementIds.Add(unchId.Value);
                    if (kind == "level" && liveUnch is Level unchLvl && el.TryGetValue("elevation", out var uEv) && uEv != null)
                    {
                        try
                        {
                            double irElevMm = (planCtx.ToFeet(Convert.ToDouble(uEv)) + planCtx.OriginFeet.Z) * 304.8;
                            RecordMonitoredLevelProtectionPlan(syncKey, unchLvl, irElevMm);
                        }
                        catch { }
                    }
                    noopCount++;
                    var unchChange = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["sync_key"] = syncKey,
                        ["kind"] = kind,
                        ["action"] = "noop",
                        ["element_id"] = unchId,
                        ["content_hash"] = hashes.FullHash,
                        ["baseline_status"] = BaselineDiffHelper.StatusUnchanged
                    };
                    if (!string.IsNullOrEmpty(bdiff.MatchedBy))
                        unchChange["matched_by"] = bdiff.MatchedBy;
                    changes.Add(unchChange);
                    continue;
                }

                // Preflight level/type checks
                var reqLevel = JsonCodec.GetString(el, "level");
                if (!string.IsNullOrEmpty(reqLevel) && !existingLevels.Contains(reqLevel) && !missingLevels.Contains(reqLevel))
                    missingLevels.Add(reqLevel);

                var reqTopLevel = JsonCodec.GetString(el, "top_level");
                if (!string.IsNullOrEmpty(reqTopLevel) && !existingLevels.Contains(reqTopLevel) && !missingLevels.Contains(reqTopLevel))
                    missingLevels.Add(reqTopLevel);

                var reqType = JsonCodec.GetString(el, "type_name");
                var reqFamily = JsonCodec.GetString(el, "family_name");
                var reqFamRef = JsonCodec.GetString(el, "family_ref");
                string effectiveCompFamily = kind == "component_family"
                    ? (reqFamily ?? JsonCodec.GetString(el, "name") ?? syncKey)
                    : reqFamily;
                string blockedFamilyMatch = null;
                bool isBlockedByNativePolicy =
                    (kind == "column" || kind == "beam" || kind == "family_instance" || kind == "mep_equipment" || kind == "component_family") &&
                    NativeFamilyPolicyHelper.IsBlockedFamilyReference(
                        reqFamRef, effectiveCompFamily, blockedFamilyRefs, blockedFamilyNames, out blockedFamilyMatch);

                if (kind == "wall" && !string.IsNullOrEmpty(reqType) && !wallTypes.Contains(reqType))
                    missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "wall_type", ["requested"] = reqType });
                else if (kind == "floor" && !string.IsNullOrEmpty(reqType) && !floorTypes.Contains(reqType))
                    missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "floor_type", ["requested"] = reqType });
                else if (kind == "ceiling" && !string.IsNullOrEmpty(reqType) && !ceilingTypes.Contains(reqType))
                    missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "ceiling_type", ["requested"] = reqType });
                else if (kind == "roof" && !string.IsNullOrEmpty(reqType) && !roofTypes.Contains(reqType))
                    missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "roof_type", ["requested"] = reqType });
                else if (kind == "toposolid" && !string.IsNullOrEmpty(reqType) && !toposolidTypes.Contains(reqType) &&
                         !BimBuilder.WillCreateOwnToposolidType(
                             fallbackTypes, reqType, BimBuilder.ResolveToposolidThicknessMm(el, planDocUnitsToFeet * 304.8), hasToposolidSeed))
                    missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "toposolid_type", ["requested"] = reqType });
                else if (kind == "stair" && !string.IsNullOrEmpty(reqType) && !stairsTypes.Contains(reqType))
                    missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "stairs_type", ["requested"] = reqType });
                else if (kind == "ramp" && !string.IsNullOrEmpty(reqType) && !floorTypes.Contains(reqType) &&
                         BimBuilder.SelectRampRepresentation(el) != "direct_shape" &&
                         !BimBuilder.WillCreateOwnRampFloorType(fallbackTypes, reqType, hasCompoundFloorSeed))
                    missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "floor_type", ["requested"] = reqType });
                else if (kind == "railing" && !string.IsNullOrEmpty(reqType) && !railingTypes.Contains(reqType) && !BimBuilder.HasInlineRailingTypeSpec(el))
                    missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "railing_type", ["requested"] = reqType });
                else if (kind == "pipe" && !string.IsNullOrEmpty(reqType) && !pipeTypes.Contains(reqType))
                    missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "pipe_type", ["requested"] = reqType });
                else if (kind == "duct" && !string.IsNullOrEmpty(reqType) && !ductTypes.Contains(reqType))
                    missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "duct_type", ["requested"] = reqType });
                else if (kind == "cable_tray" && !string.IsNullOrEmpty(reqType) && !cableTrayTypes.Contains(reqType))
                    missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "cable_tray_type", ["requested"] = reqType });
                else if (kind == "conduit" && !string.IsNullOrEmpty(reqType) && !conduitTypes.Contains(reqType))
                    missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "conduit_type", ["requested"] = reqType });
                else if ((kind == "column" || kind == "beam" || kind == "family_instance" || kind == "mep_equipment") && !string.IsNullOrEmpty(reqType) && !isBlockedByNativePolicy)
                {
                    bool found = !string.IsNullOrEmpty(reqFamRef) && pendingFamilyRefs.Contains(reqFamRef);
                    if (!found)
                    {
                        found = famSymbols.Any(s =>
                            !blockedFamilyNames.Contains(s.FamilyName ?? string.Empty) &&
                            string.Equals(s.Name, reqType, StringComparison.OrdinalIgnoreCase) &&
                            (string.IsNullOrEmpty(reqFamily) || string.Equals(s.FamilyName, reqFamily, StringComparison.OrdinalIgnoreCase)));
                    }
                    if (!found && !string.IsNullOrEmpty(reqFamily) && pendingFamilies.Contains(reqFamily))
                        found = true;
                    if (!found)
                        missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "family_symbol", ["requested"] = $"{reqFamily}:{reqType}" });
                }

                string action;
                long? existingId = null;
                double? moveMm = null;
                if (isBlockedByNativePolicy)
                {
                    action = "conflict";
                    var collisionEx = NativeFamilyPolicyHelper.BuildBlockedFamilyCollisionException(syncKey, blockedFamilyMatch);
                    conflicts.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["sync_key"] = syncKey,
                        ["kind"] = kind,
                        ["code"] = collisionEx.ErrorCode,
                        ["message"] = collisionEx.Message,
                        ["hint"] = collisionEx.Hint,
                        ["context"] = collisionEx.Context
                    });
                }
                else if (!tracked.TryGetValue(syncKey, out var rec) || rec.Element == null)
                {
                    var rekeyedTracked = (bdiff != null && bdiff.Status == BaselineDiffHelper.StatusChanged)
                        ? TryResolveBaselineTrackedRecord(doc, bdiff, kind, tracked, claimedBaselineUidsPlan)
                        : null;
                    if (rekeyedTracked != null)
                    {
                        existingId = rekeyedTracked.ElementId;
                        if (!string.IsNullOrEmpty(rekeyedTracked.UniqueId))
                            claimedBaselineUidsPlan.Add(rekeyedTracked.UniqueId);
                        if (!string.IsNullOrEmpty(rekeyedTracked.SyncKey))
                            seenKeys.Add(rekeyedTracked.SyncKey);
                        if (kind == "level" && rekeyedTracked.Element is Level rekeyedLvl && el.TryGetValue("elevation", out var rEv) && rEv != null)
                        {
                            try
                            {
                                double irElevMm = (planCtx.ToFeet(Convert.ToDouble(rEv)) + planCtx.OriginFeet.Z) * 304.8;
                                RecordMonitoredLevelProtectionPlan(syncKey, rekeyedLvl, irElevMm);
                            }
                            catch { }
                        }
                        action = bdiff.ParamsOnly ? "update_params" : "update";
                        updateCount++;
                    }
                    else
                    {
                    var adoptedRec = TryAdoptByUniqueId(doc, el, syncKey, kind, tracked, trackedUniqueIdsPlan)
                        ?? TryAdoptByElementId(doc, el, syncKey, kind, trackedUniqueIdsPlan);
                    if (adoptedRec != null)
                    {
                        existingId = adoptedRec.ElementId;
                        trackedUniqueIdsPlan.Add(adoptedRec.UniqueId);
                        if (!string.IsNullOrEmpty(adoptedRec.UniqueId))
                            claimedBaselineUidsPlan.Add(adoptedRec.UniqueId);
                        if (kind == "level" && adoptedRec.Element is Level adoptedLvl && el.TryGetValue("elevation", out var aEv) && aEv != null)
                        {
                            try
                            {
                                double irElevMm = (planCtx.ToFeet(Convert.ToDouble(aEv)) + planCtx.OriginFeet.Z) * 304.8;
                                RecordMonitoredLevelProtectionPlan(syncKey, adoptedLvl, irElevMm);
                            }
                            catch { }
                        }
                        if (bdiff != null && bdiff.Status == BaselineDiffHelper.StatusChanged && bdiff.ParamsOnly)
                        {
                            action = "update_params";
                            updateCount++;
                        }
                        else
                        {
                            action = "adopt";
                            adoptCount++;
                        }
                    }
                    else
                    {
                        var datum = kind == "level" || kind == "grid"
                            ? BimBuilder.PlanNamedDatum(doc, el, kind, syncKey, planCtx, levelsByNamePlan, sourceId, keepExistingLevels)
                            : null;
                        action = datum?.Action ?? "create";
                        existingId = datum?.ElementId;
                        if (datum != null && datum.MonitoredProtected && existingId.HasValue &&
                            doc.GetElement(new ElementId(existingId.Value)) is Level monDatumLvl &&
                            datum.IrElevationMm.HasValue)
                        {
                            RecordMonitoredLevelProtectionPlan(syncKey, monDatumLvl, datum.IrElevationMm.Value);
                        }
                        if (action == "adopt")
                        {
                            adoptCount++;
                            moveMm = datum.MoveMm;
                        }
                        else if (action == "conflict")
                        {
                            conflicts.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["sync_key"] = syncKey,
                                ["kind"] = kind,
                                ["code"] = datum.Conflict.ErrorCode,
                                ["message"] = datum.Conflict.Message,
                                ["hint"] = datum.Conflict.Hint,
                                ["context"] = datum.Conflict.Context
                            });
                        }
                        else
                        {
                            createCount++;
                        }
                    }
                    }
                }
                else
                {
                    existingId = rec.ElementId;
                    if (!string.IsNullOrEmpty(rec.UniqueId))
                        claimedBaselineUidsPlan.Add(rec.UniqueId);
                    if (kind == "level" && rec.Element is Level trackedLvl && el.TryGetValue("elevation", out var tEv) && tEv != null)
                    {
                        try
                        {
                            double irElevMm = (planCtx.ToFeet(Convert.ToDouble(tEv)) + planCtx.OriginFeet.Z) * 304.8;
                            RecordMonitoredLevelProtectionPlan(syncKey, trackedLvl, irElevMm);
                        }
                        catch { }
                    }
                    if (bdiff != null && bdiff.Status == BaselineDiffHelper.StatusChanged)
                    {
                        action = bdiff.ParamsOnly ? "update_params" : "update";
                        updateCount++;
                    }
                    else
                    {
                        action = PlanActionForTracked(rec.ContentHash, el, hashes, applyAnnotations);
                        if (action == "noop")
                            noopCount++;
                        else
                            updateCount++;

                        // apply builds an incomplete railing type again and replaces a type of another thickness,
                        // even when the element itself has not changed.
                        if (action == "noop" &&
                            (BimBuilder.HasIncompleteOwnRailingType(doc, rec.Element) ||
                             BimBuilder.NeedsThicknessTypeRebind(doc, rec.Element, kind, el, fallbackTypes, planDocUnitsToFeet * 304.8)))
                        {
                            action = "update";
                            noopCount--;
                            updateCount++;
                        }

                        if (action == "noop" &&
                            rec.Element != null &&
                            (BimBuilder.NeedsIfcExportUpdate(doc, rec.Element, el) ||
                             BimBuilder.NeedsSharedParamMetadataUpdate(doc, rec.Element, el, applyAnnotations, sharedParamSession, sharedParamPlan, planDocUnitsToFeet, claimedCellsByWallPlan)))
                        {
                            action = "update_params";
                            noopCount--;
                            updateCount++;
                        }
                    }
                }

                if (existingId.HasValue && existingId.Value > 0)
                    seenElementIds.Add(existingId.Value);

                var change = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = syncKey,
                    ["kind"] = kind,
                    ["action"] = action,
                    ["element_id"] = existingId,
                    ["content_hash"] = hashes.FullHash
                };
                if (moveMm.HasValue)
                    change["move_mm"] = moveMm.Value;
                if (bdiff != null)
                {
                    change["baseline_status"] = bdiff.Status;
                    if (!string.IsNullOrEmpty(bdiff.MatchedBy))
                        change["matched_by"] = bdiff.MatchedBy;
                    if (bdiff.ChangedFields.Count > 0)
                        change["changed_fields"] = bdiff.ChangedFields.Cast<object>().ToList();
                    if (bdiff.ProtectedFields.Count > 0)
                        change["protected_fields"] = bdiff.ProtectedFields.Cast<object>().ToList();
                }
                changes.Add(change);
            }

            if (baselineDiff != null)
            {
                foreach (var rem in baselineDiff.Removed)
                {
                    if (!rem.WillDelete)
                        continue;
                    var doomed = TryResolveBaselineRevitElement(doc, rem.UniqueId, rem.ElementId, rem.SyncKey, tracked);
                    long? doomedId = doomed != null ? doomed.Id.Value : rem.ElementId;
                    // Mark explicitly authorized deletion as already handled so --prune does not double-count
                    // it or emit a contradictory PRUNE_SKIPPED_ADOPTED_NATIVE warning.
                    if (!string.IsNullOrEmpty(rem.SyncKey))
                        seenKeys.Add(rem.SyncKey);
                    if (doomedId.HasValue && doomedId.Value > 0)
                        seenElementIds.Add(doomedId.Value);
                    deleteCount++;
                    changes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["sync_key"] = rem.SyncKey,
                        ["kind"] = string.IsNullOrWhiteSpace(rem.Kind) ? (doomed?.Category?.Name ?? "baseline") : rem.Kind,
                        ["action"] = "delete",
                        ["element_id"] = doomedId,
                        ["baseline_status"] = BaselineDiffHelper.StatusRemoved,
                        ["explicit_delete"] = true
                    });
                }
            }

            if (prune && !string.IsNullOrEmpty(sourceId))
            {
                foreach (var kv in tracked)
                {
                    if (IsPrunable(kv.Key, kv.Value.SourceId, sourceId, seenKeys, onlyPatterns, kv.Value.ElementId, seenElementIds, kv.Value.OriginOwner, kv.Value.IsViewOrViewSpecific))
                    {
                        deleteCount++;
                        changes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = kv.Key,
                            ["kind"] = kv.Value.Element?.Category?.Name ?? "tracked",
                            ["action"] = "delete",
                            ["element_id"] = kv.Value.ElementId
                        });
                    }
                    else if (IsPruneSkippedAdoptedNative(kv.Key, kv.Value.SourceId, sourceId, seenKeys, onlyPatterns, kv.Value.ElementId, seenElementIds, kv.Value.OriginOwner, kv.Value.IsViewOrViewSpecific))
                    {
                        planWarnings.Add(BuildPruneSkippedAdoptedNativeWarning(
                            kv.Key,
                            kv.Value.ElementId,
                            kv.Value.Element?.Category?.Name ?? "tracked"));
                    }
                }
            }

            var drawingsPlan = PlanDrawings(
                doc, ir, sourceId, prune, onlyPatterns, tracked, seenKeys, levelsByNamePlan, planWarnings, out bool drawingsHasChanges);

            var projInfoPlan = BimBuilder.PlanProjectInfo(doc, planCtx, ir, onlyPatterns, sharedParamSession, sharedParamPlan);
            bool projInfoHasChanges = projInfoPlan != null &&
                string.Equals(JsonCodec.GetString(projInfoPlan, "action"), "update", StringComparison.OrdinalIgnoreCase);

            var lossySummary = NativeFamilyPolicyHelper.SummarizeLossyElements(sortedElements);
            var actionBySyncKey = new Dictionary<string, string>(StringComparer.Ordinal);
            foreach (var c in changes.OfType<Dictionary<string, object>>())
            {
                string sk = JsonCodec.GetString(c, "sync_key", string.Empty);
                string act = JsonCodec.GetString(c, "action", string.Empty);
                if (!string.IsNullOrEmpty(sk))
                    actionBySyncKey[sk] = act;
            }
            lossySummary.TargetedCount = sortedElements.Count(el =>
            {
                string sk = JsonCodec.GetString(el, "sync_key", string.Empty);
                return NativeFamilyPolicyHelper.TryExtractElementLossy(el) != null &&
                       actionBySyncKey.TryGetValue(sk, out string act) &&
                       NativeFamilyPolicyHelper.IsTargetedWriteAction(act);
            });

            var planRes = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["document"] = doc.Title ?? string.Empty,
                ["source_id"] = sourceId,
                ["origin"] = planCtx.OriginMode,
                ["prune"] = prune,
                ["fallback_types"] = fallbackTypes,
                ["family_policy"] = normalizedFamilyPolicy,
                ["keep_existing_levels"] = keepExistingLevels,
                ["has_changes"] = (createCount + updateCount + adoptCount + deleteCount + conflicts.Count + sharedParamPlan.Actions.Count) > 0 || projInfoHasChanges || drawingsHasChanges,
                ["summary"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["create"] = createCount,
                    ["update"] = updateCount,
                    ["adopt"] = adoptCount,
                    ["delete"] = deleteCount,
                    ["noop"] = noopCount,
                    ["conflict"] = conflicts.Count,
                    ["total"] = elements.Count
                },
                ["lossy_summary"] = lossySummary.ToDictionary(includeTargetedCount: true),
                ["conflicts"] = conflicts,
                ["missing_levels"] = missingLevels,
                ["missing_types"] = missingTypes,
                ["warnings"] = planWarnings,
                ["changes"] = changes
            };
            if (baselineDiff != null)
                planRes["baseline_diff"] = baselineDiff.ToDictionary();
            if (levelCompensationPlan != null)
                planRes["kept_levels"] = levelCompensationPlan.ToSummaryDictionary();
            if (drawingsPlan != null)
                planRes["drawings"] = drawingsPlan;
            if (sharedParamPlan.Actions.Count > 0)
                planRes["shared_params_to_create"] = sharedParamPlan.Actions.Select(a => (object)a.ToResultDict(forApply: false)).ToList();
            if (projInfoPlan != null)
                planRes["project_info"] = projInfoPlan;
            if (basePointInfoPlan != null)
                planRes["project_base_point"] = basePointInfoPlan;
            if (familyActions.Count > 0)
                planRes["family_actions"] = familyActions;
            if (familyPlan.Count > 0)
                planRes["family_plan"] = familyPlan;
            return planRes;
        }
    }
}
