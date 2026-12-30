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
        public static Dictionary<string, object> Plan(
            Document doc,
            Dictionary<string, object> ir,
            bool prune,
            bool fallbackTypes,
            bool applyAnnotations,
            IList<string> onlyPatterns = null,
            IList<string> unmatchedIrOnlyPatterns = null,
            string sharedParamsPath = null,
            string familyPolicy = NativeFamilyPolicyHelper.PolicyExisting)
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
                    else if (stKind == "railing" && BimBuilder.TryParseRailingSystemTypeSpec(st, out _)) railingTypes.Add(stName);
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
            foreach (var lvl in new FilteredElementCollector(doc).OfClass(typeof(Level)).Cast<Level>())
            {
                if (!string.IsNullOrEmpty(lvl.Name) && !levelsByNamePlan.ContainsKey(lvl.Name))
                {
                    levelsByNamePlan[lvl.Name] = lvl;
                    revitLevelElevMmByName[lvl.Name] = lvl.ProjectElevation * 304.8;
                }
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

            foreach (var el in sortedElements)
            {
                var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
                var kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).ToLowerInvariant();
                var hashes = ElementTracker.ComputeHashes(el, includeAnnotationWriteParams: applyAnnotations);
                seenKeys.Add(syncKey);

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
                    var adoptedRec = TryAdoptByUniqueId(doc, el, syncKey, kind, tracked, trackedUniqueIdsPlan);
                    if (adoptedRec != null)
                    {
                        action = "adopt";
                        existingId = adoptedRec.ElementId;
                        adoptCount++;
                        trackedUniqueIdsPlan.Add(adoptedRec.UniqueId);
                    }
                    else
                    {
                        var datum = kind == "level" || kind == "grid"
                            ? BimBuilder.PlanNamedDatum(doc, el, kind, syncKey, planCtx, levelsByNamePlan, sourceId)
                            : null;
                        action = datum?.Action ?? "create";
                        existingId = datum?.ElementId;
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
                else
                {
                    existingId = rec.ElementId;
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
                changes.Add(change);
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
