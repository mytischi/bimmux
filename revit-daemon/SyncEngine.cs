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
    /// <summary>
    /// Terraform-style plan / apply / pull engine backed by ExtensibleStorage Element Tracking.
    /// Supports Scene/BIM IR v0.1 and v0.2 (native MEP primitives and topological connectors).
    /// </summary>
    internal static class SyncEngine
    {
        private static readonly HashSet<string> SupportedSchemaVersions = new HashSet<string>(StringComparer.Ordinal)
        {
            "0.1",
            "0.2",
            "0.3"
        };

        private static readonly HashSet<string> MepKinds = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "pipe",
            "duct",
            "cable_tray",
            "conduit",
            "mep_equipment"
        };

        private static readonly Dictionary<string, int> KindOrder = new Dictionary<string, int>(StringComparer.OrdinalIgnoreCase)
        {
            ["level"] = 10,
            ["grid"] = 20,
            ["toposolid"] = 25,
            ["property_line"] = 26,
            ["wall"] = 30,
            ["floor"] = 35,
            ["roof"] = 35,
            ["ceiling"] = 35,
            ["column"] = 40,
            ["beam"] = 45,
            ["stair"] = 48,
            ["ramp"] = 48,
            ["direct_shape"] = 50,
            ["component_family"] = 52,
            ["railing"] = 55,
            ["opening"] = 60,
            ["family_instance"] = 70,
            ["pipe"] = 72,
            ["duct"] = 72,
            ["cable_tray"] = 72,
            ["conduit"] = 72,
            ["mep_equipment"] = 74,
            ["room"] = 80,
            ["area"] = 80
        };

        internal static int GetKindOrder(string kind)
        {
            if (string.IsNullOrWhiteSpace(kind)) return 90;
            return KindOrder.TryGetValue(kind.Trim(), out var o) ? o : 90;
        }

        internal static bool IsSupportedSchemaVersion(string version)
        {
            if (string.IsNullOrWhiteSpace(version)) return false;
            return SupportedSchemaVersions.Contains(version.Trim());
        }

        internal static bool IsMepKind(string kind)
        {
            return !string.IsNullOrWhiteSpace(kind) && MepKinds.Contains(kind.Trim());
        }

        /// <summary>
        /// Stage 3 (ARC-68): Extracts an optional Revit UniqueId adoption hint from an IR element
        /// (`revit_unique_id` or `revit.unique_id`) carried across a lossless BIMCraft round-trip.
        /// </summary>
        internal static string ExtractAdoptionUniqueId(Dictionary<string, object> el)
        {
            if (el == null) return null;
            string direct = JsonCodec.GetString(el, "revit_unique_id")?.Trim();
            if (!string.IsNullOrEmpty(direct))
                return direct;
            var revitObj = JsonCodec.GetObject(el, "revit");
            string nested = JsonCodec.GetString(revitObj, "unique_id")?.Trim();
            return string.IsNullOrEmpty(nested) ? null : nested;
        }

        /// <summary>
        /// Pure-managed guard deciding whether an untracked IR element may safely adopt an existing
        /// Revit element by UniqueId (preventing duplicates after Revit -> BIMCraft -> Revit round-trip).
        /// </summary>
        internal static bool CanAdoptElementByUniqueId(
            bool hasTrackedMatch,
            string candidateUniqueId,
            bool uniqueIdExistsInDoc,
            bool alreadyTrackedUnderDifferentKey,
            bool categoryMatches)
        {
            if (hasTrackedMatch) return false;
            if (string.IsNullOrWhiteSpace(candidateUniqueId)) return false;
            if (!uniqueIdExistsInDoc) return false;
            if (alreadyTrackedUnderDifferentKey) return false;
            return categoryMatches;
        }

        private static bool IsRevitElementCompatibleWithIrKind(Element candidate, string irKind)
        {
            if (candidate == null || string.IsNullOrWhiteSpace(irKind)) return false;
            switch (irKind.Trim().ToLowerInvariant())
            {
                case "level": return candidate is Level;
                case "grid": return candidate is Grid;
                case "wall": return candidate is Wall;
                case "floor": return candidate is Floor;
                case "roof": return candidate is RoofBase;
                case "ceiling": return candidate is Ceiling;
                case "toposolid": return candidate is Toposolid;
                case "pipe": return candidate is Pipe;
                case "duct": return candidate is Duct;
                case "cable_tray": return candidate is CableTray;
                case "conduit": return candidate is Conduit;
                case "room": return candidate is Room;
                case "area": return candidate is Area;
                case "direct_shape": return candidate is DirectShape;
                case "property_line": return BimBuilder.IsPropertyLine(candidate);
                case "opening": return candidate is Opening;
                case "stair": return candidate is Stairs || candidate is DirectShape;
                case "ramp":
                    return candidate is Floor
                        || candidate is DirectShape
                        || (candidate.Category != null && candidate.Category.Id.Value == (long)BuiltInCategory.OST_Ramps);
                case "railing": return candidate is Railing;
                case "column":
                case "beam":
                case "family_instance":
                case "component_family":
                case "mep_equipment":
                    return candidate is FamilyInstance;
                default:
                    return false;
            }
        }

        private static TrackRecord TryAdoptByUniqueId(
            Document doc,
            Dictionary<string, object> el,
            string syncKey,
            string kind,
            Dictionary<string, TrackRecord> tracked,
            HashSet<string> trackedUniqueIds)
        {
            string uid = ExtractAdoptionUniqueId(el);
            if (string.IsNullOrWhiteSpace(uid))
                return null;

            Element candidate = null;
            try { candidate = doc.GetElement(uid); } catch { }
            bool exists = candidate != null && IsElementAlive(doc, candidate);
            bool alreadyClaimed = exists && trackedUniqueIds.Contains(candidate.UniqueId);
            bool catOk = exists && IsRevitElementCompatibleWithIrKind(candidate, kind);

            if (!CanAdoptElementByUniqueId(false, uid, exists, alreadyClaimed, catOk))
                return null;

            return new TrackRecord
            {
                SyncKey = syncKey,
                SourceId = string.Empty,
                ContentHash = string.Empty,
                ElementId = candidate.Id.Value,
                UniqueId = candidate.UniqueId,
                Element = candidate
            };
        }

        internal static HashSet<string> ExpandPullCategories(IEnumerable<string> rawCategories)
        {
            var cats = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            if (rawCategories != null)
            {
                foreach (var raw in rawCategories)
                {
                    var s = raw?.Trim();
                    if (string.IsNullOrEmpty(s)) continue;
                    if (string.Equals(s, "MEP", StringComparison.OrdinalIgnoreCase))
                    {
                        cats.Add("Pipes");
                        cats.Add("Ducts");
                        cats.Add("CableTrays");
                        cats.Add("Conduits");
                        cats.Add("MepEquipment");
                    }
                    else if (string.Equals(s, "OST_PipeCurves", StringComparison.OrdinalIgnoreCase))
                    {
                        cats.Add("Pipes");
                    }
                    else if (string.Equals(s, "OST_DuctCurves", StringComparison.OrdinalIgnoreCase))
                    {
                        cats.Add("Ducts");
                    }
                    else if (string.Equals(s, "OST_CableTray", StringComparison.OrdinalIgnoreCase))
                    {
                        cats.Add("CableTrays");
                    }
                    else if (string.Equals(s, "OST_Conduit", StringComparison.OrdinalIgnoreCase))
                    {
                        cats.Add("Conduits");
                    }
                    else if (string.Equals(s, "OST_Stairs", StringComparison.OrdinalIgnoreCase))
                    {
                        cats.Add("Stairs");
                    }
                    else if (string.Equals(s, "OST_Ramps", StringComparison.OrdinalIgnoreCase))
                    {
                        cats.Add("Ramps");
                    }
                    else if (string.Equals(s, "OST_StairsRailing", StringComparison.OrdinalIgnoreCase))
                    {
                        cats.Add("Railings");
                    }
                    else if (string.Equals(s, "OST_MechanicalEquipment", StringComparison.OrdinalIgnoreCase) ||
                             string.Equals(s, "OST_ElectricalEquipment", StringComparison.OrdinalIgnoreCase) ||
                             string.Equals(s, "OST_PlumbingFixtures", StringComparison.OrdinalIgnoreCase) ||
                             string.Equals(s, "MechanicalEquipment", StringComparison.OrdinalIgnoreCase) ||
                             string.Equals(s, "ElectricalEquipment", StringComparison.OrdinalIgnoreCase) ||
                             string.Equals(s, "PlumbingFixtures", StringComparison.OrdinalIgnoreCase))
                    {
                        cats.Add("MepEquipment");
                        cats.Add(s);
                    }
                    else
                    {
                        cats.Add(s);
                    }
                }
            }

            if (cats.Count == 0)
            {
                cats.UnionWith(new[]
                {
                    "Levels", "Grids", "Walls", "Floors", "Roofs", "Ceilings", "Toposolids",
                    "Columns", "Beams", "Stairs", "Ramps", "Railings",
                    "Openings", "DirectShapes", "FamilyInstances", "Rooms", "Areas",
                    "Pipes", "Ducts", "CableTrays", "Conduits"
                });
            }

            return cats;
        }

        private static void ValidateSchemaVersion(Dictionary<string, object> ir)
        {
            var ver = JsonCodec.GetString(ir, "schema_version");
            if (!string.IsNullOrWhiteSpace(ver) && !IsSupportedSchemaVersion(ver))
            {
                throw new BimmuxException(
                    "INVALID_SCHEMA_VERSION",
                    $"Unsupported schema_version '{ver}'; supported versions are '0.1', '0.2', and '0.3'.",
                    hint: "Set top-level \"schema_version\": \"0.1\", \"0.2\", or \"0.3\".",
                    retryable: false,
                    field: "schema_version",
                    context: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["got"] = ver,
                        ["supported"] = new List<object> { "0.1", "0.2", "0.3" }
                    });
            }
        }

        public static Dictionary<string, object> Plan(
            Document doc,
            Dictionary<string, object> ir,
            bool prune,
            bool fallbackTypes,
            bool applyAnnotations,
            IList<string> onlyPatterns = null,
            IList<string> unmatchedIrOnlyPatterns = null,
            string sharedParamsPath = null)
        {
            ValidateSchemaVersion(ir);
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
                else if (string.Equals(elKind, "component_family", StringComparison.OrdinalIgnoreCase))
                {
                    var fn = JsonCodec.GetString(el, "family_name") ?? JsonCodec.GetString(el, "name") ?? JsonCodec.GetString(el, "sync_key");
                    if (!string.IsNullOrWhiteSpace(fn))
                    {
                        pendingFamilies.Add(fn.Trim());
                        pendingFamilies.Add(BimBuilder.SanitizeFamilyName(fn));
                    }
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

            var familyPlan = new List<object>();
            var pendingFamilyRefs = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            if (ir.TryGetValue("family_definitions", out var famPlanObj) && famPlanObj is IList<object> famPlanList)
            {
                var loadedFamNames = new HashSet<string>(
                    new FilteredElementCollector(doc).OfClass(typeof(Family)).Cast<Family>().Select(f => f.Name),
                    StringComparer.OrdinalIgnoreCase);
                string revitVer = doc?.Application?.VersionNumber ?? "2024";
                foreach (var fd in BimBuilder.SortFamilyDefinitionsTopologically(famPlanList.OfType<Dictionary<string, object>>().ToList()))
                {
                    var fk = JsonCodec.GetString(fd, "key", string.Empty)?.Trim() ?? string.Empty;
                    var fn = JsonCodec.GetString(fd, "name")?.Trim() ?? fk;
                    if (!string.IsNullOrEmpty(fk)) pendingFamilyRefs.Add(fk);
                    if (!string.IsNullOrEmpty(fn))
                    {
                        pendingFamilies.Add(fn);
                        pendingFamilies.Add(BimBuilder.SanitizeFamilyName(fn));
                    }
                    var resolve = JsonCodec.GetObject(fd, "resolve");
                    var tf = JsonCodec.GetString(resolve, "target_family");
                    var lp = JsonCodec.GetString(resolve, "library_path");
                    string defHash = BimBuilder.ComputeFamilyDefinitionHash(fd);
                    string cachePath = BimBuilder.ResolveRfaCachePath(revitVer, defHash);
                    bool loaded = !string.IsNullOrWhiteSpace(tf) && loadedFamNames.Contains(tf.Trim());
                    bool hasLib = !string.IsNullOrWhiteSpace(lp) && System.IO.File.Exists(Environment.ExpandEnvironmentVariables(lp.Trim()));
                    bool hasCache = System.IO.File.Exists(cachePath);
                    familyPlan.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["key"] = fk,
                        ["name"] = fn,
                        ["tier"] = BimBuilder.PlanFamilyResolutionTier(fd, loaded, hasLib, hasCache),
                        ["hash"] = defHash
                    });
                }
            }

            var changes = new List<object>();
            var missingTypes = new List<object>();
            var missingLevels = new List<string>();
            var conflicts = new List<object>();
            var planCtx = new CoordContext(doc, ir);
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
                else if ((kind == "column" || kind == "beam" || kind == "family_instance" || kind == "mep_equipment") && !string.IsNullOrEmpty(reqType))
                {
                    var reqFamRef = JsonCodec.GetString(el, "family_ref");
                    bool found = !string.IsNullOrEmpty(reqFamRef) && pendingFamilyRefs.Contains(reqFamRef);
                    if (!found)
                    {
                        found = famSymbols.Any(s =>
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
                if (!tracked.TryGetValue(syncKey, out var rec) || rec.Element == null)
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
                    if (IsPrunable(kv.Key, kv.Value.SourceId, sourceId, seenKeys, onlyPatterns, kv.Value.ElementId, seenElementIds))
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
                }
            }

            var projInfoPlan = BimBuilder.PlanProjectInfo(doc, planCtx, ir, onlyPatterns, sharedParamSession, sharedParamPlan);
            bool projInfoHasChanges = projInfoPlan != null &&
                string.Equals(JsonCodec.GetString(projInfoPlan, "action"), "update", StringComparison.OrdinalIgnoreCase);

            var planRes = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["document"] = doc.Title ?? string.Empty,
                ["source_id"] = sourceId,
                ["origin"] = planCtx.OriginMode,
                ["prune"] = prune,
                ["fallback_types"] = fallbackTypes,
                ["has_changes"] = (createCount + updateCount + adoptCount + deleteCount + conflicts.Count + sharedParamPlan.Actions.Count) > 0 || projInfoHasChanges,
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
                ["conflicts"] = conflicts,
                ["missing_levels"] = missingLevels,
                ["missing_types"] = missingTypes,
                ["warnings"] = planWarnings,
                ["changes"] = changes
            };
            if (sharedParamPlan.Actions.Count > 0)
                planRes["shared_params_to_create"] = sharedParamPlan.Actions.Select(a => (object)a.ToResultDict(forApply: false)).ToList();
            if (projInfoPlan != null)
                planRes["project_info"] = projInfoPlan;
            if (basePointInfoPlan != null)
                planRes["project_base_point"] = basePointInfoPlan;
            if (familyPlan.Count > 0)
                planRes["family_plan"] = familyPlan;
            return planRes;
        }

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

            var pass0Summary = new Dictionary<string, object>(StringComparer.Ordinal);
            Dictionary<string, object> projectInfoResult = null;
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
                resolveSyncKeyByElementId: id => elementIdToSyncKey.TryGetValue(id, out var sk) ? sk : null))
            {
                var buildCtx = new BimBuildContext(doc, ctx, fallbackTypes, baseDir, tracked, warnings, txContext, ir, sourceId);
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
                    if (existing != null && !IsElementAlive(doc, existing.Element))
                    {
                        // Element was cascade-deleted earlier in this apply batch (e.g. its host wall was recreated).
                        // Treat as missing so Case C cleanly recreates it instead of returning a ghost "noop".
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
                            ElementTracker.Write(existing.Element, syncKey, sourceId, hashes.Encoded);
                            existing.ContentHash = hashes.Encoded;
                            seenElementIds.Add(existing.ElementId);
                            batch.ProtectElementId(existing.ElementId);
                            if (existing.Element is MEPCurve)
                                mepCurveIds.Add(existing.Element.Id);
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
                        }
                        if (existing != null && existing.ElementId > 0)
                        {
                            seenElementIds.Add(existing.ElementId);
                            batch.ProtectElementId(existing.ElementId);
                        }
                        ElementTracker.Write(itemRes.Element, syncKey, sourceId, hashes.Encoded);
                        txContext.EndElement(keep: true);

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
                        if (IsPrunable(kv.Key, kv.Value.SourceId, sourceId, seenKeys, onlyPatterns, kv.Value.ElementId, seenElementIds))
                            toDelete.Add(kv.Value);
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
                catch
                {
                    progress?.MarkRolledBack();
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
            if (batch.Enabled)
                applyRes["batch"] = batch.ToResult(elements.Count);
            return applyRes;
            }
        }

        public static Dictionary<string, object> Pull(Document doc, Dictionary<string, object> paramObj)
        {
            var units = (JsonCodec.GetString(paramObj, "units", "mm") ?? "mm").Trim().ToLowerInvariant();
            var origin = (JsonCodec.GetString(paramObj, "origin", "project_base") ?? "project_base").Trim().ToLowerInvariant();
            bool trackedOnly = JsonCodec.GetBool(paramObj, "tracked_only", false);
            bool includeInserts = JsonCodec.GetBool(paramObj, "include_inserts", false);
            bool insertsAsInstances = JsonCodec.GetBool(paramObj, "inserts_as_instances", false);
            bool includeLinks = JsonCodec.GetBool(paramObj, "include_links", false);
            bool includeQuantities = JsonCodec.GetBool(paramObj, "include_quantities", false);

            var extraParams = new List<string>();
            if (paramObj != null && paramObj.TryGetValue("extra_params", out var epObj) && epObj is IList<object> epList)
            {
                foreach (var ep in epList)
                {
                    var s = Convert.ToString(ep)?.Trim();
                    if (!string.IsNullOrEmpty(s))
                        extraParams.Add(s);
                }
            }

            var rawCats = new List<string>();
            if (paramObj != null && paramObj.TryGetValue("categories", out var catObj) && catObj is IList<object> catList && catList.Count > 0)
            {
                foreach (var c in catList)
                {
                    var s = Convert.ToString(c)?.Trim();
                    if (!string.IsNullOrEmpty(s)) rawCats.Add(s);
                }
            }
            var cats = ExpandPullCategories(rawCats);

            var headerIr = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["units"] = units,
                ["coord_system"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["origin"] = origin }
            };
            var ctx = new CoordContext(doc, headerIr);
            var outElements = new List<object>();
            var outDiagnostics = new List<object>();
            var outSystemTypes = new List<object>();
            var seenSystemTypeNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            bool pulledAnyMep = false;

            PullFromDocument(doc, ctx, null, null, cats, trackedOnly, includeInserts, insertsAsInstances, includeQuantities, extraParams, outElements, outDiagnostics, outSystemTypes, seenSystemTypeNames, ref pulledAnyMep);

            int linksIncluded = 0;
            if (includeLinks)
            {
                foreach (RevitLinkInstance linkInst in new FilteredElementCollector(doc).OfClass(typeof(RevitLinkInstance)))
                {
                    var linkDoc = linkInst.GetLinkDocument();
                    if (linkDoc == null) continue;
                    var xf = linkInst.GetTotalTransform();
                    var linkMeta = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["link_name"] = linkDoc.Title ?? linkInst.Name ?? string.Empty,
                        ["link_path"] = linkDoc.PathName ?? string.Empty,
                        ["link_instance_id"] = linkInst.Id.Value
                    };
                    // Linked elements are usually untracked in host ES, so always pull all requested categories from links
                    PullFromDocument(linkDoc, ctx, xf, linkMeta, cats, trackedOnly: false, includeInserts: includeInserts, insertsAsInstances: insertsAsInstances, includeQuantities: includeQuantities, extraParams: extraParams, outElements: outElements, outDiagnostics: outDiagnostics, outSystemTypes: outSystemTypes, seenSystemTypeNames: seenSystemTypeNames, ref pulledAnyMep);
                    linksIncluded++;
                }
            }

            var resultDoc = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["schema_version"] = outSystemTypes.Count > 0 ? "0.3" : (pulledAnyMep ? "0.2" : "0.1"),
                ["units"] = units,
                ["coord_system"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["origin"] = origin,
                    ["offset"] = new List<object> { 0, 0, 0 },
                    ["rotation_deg"] = 0
                },
                ["source"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["id"] = "revit:" + (doc.Title ?? "untitled"),
                    ["tool"] = "bimmux-revit-daemon",
                    ["file"] = doc.PathName ?? string.Empty,
                    ["generated_at"] = DateTime.UtcNow.ToString("O"),
                    ["include_inserts"] = includeInserts,
                    ["inserts_as_instances"] = insertsAsInstances,
                    ["include_links"] = includeLinks,
                    ["include_quantities"] = includeQuantities,
                    ["links_included"] = linksIncluded
                },
                ["elements"] = outElements
            };
            if (outSystemTypes.Count > 0)
                resultDoc["system_types"] = outSystemTypes;
            var pulledProjectInfo = ExtractPulledProjectInfo(doc, extraParams);
            if (pulledProjectInfo != null)
                resultDoc["project_info"] = pulledProjectInfo;
            if (outDiagnostics.Count > 0)
                resultDoc["diagnostics"] = outDiagnostics;
            return resultDoc;
        }

        private static Dictionary<string, object> ExtractPulledProjectInfo(Document doc, IList<string> extraParams)
        {
            var projInfo = doc?.ProjectInformation;
            if (projInfo == null)
                return null;

            var projParams = new Dictionary<string, object>(StringComparer.Ordinal);
            var standardBips = new[]
            {
                BuiltInParameter.PROJECT_NAME,
                BuiltInParameter.PROJECT_NUMBER,
                BuiltInParameter.PROJECT_ADDRESS,
                BuiltInParameter.PROJECT_STATUS,
                BuiltInParameter.CLIENT_NAME,
                BuiltInParameter.PROJECT_ISSUE_DATE,
                BuiltInParameter.PROJECT_BUILDING_NAME,
                BuiltInParameter.PROJECT_ORGANIZATION_NAME,
                BuiltInParameter.PROJECT_ORGANIZATION_DESCRIPTION,
                BuiltInParameter.PROJECT_AUTHOR
            };

            foreach (var bip in standardBips)
            {
                var p = projInfo.get_Parameter(bip);
                if (p == null || p.IsReadOnly || !p.HasValue) continue;
                var pName = p.Definition?.Name;
                if (string.IsNullOrEmpty(pName) || projParams.ContainsKey(pName)) continue;
                var val = ReadPulledParameterValue(p);
                if (val != null)
                    projParams[pName] = val;
            }

            bool hasExtra = extraParams != null && extraParams.Count > 0;
            foreach (Parameter p in projInfo.Parameters)
            {
                if (p == null || p.IsReadOnly || !p.HasValue) continue;
                var pName = p.Definition?.Name;
                if (string.IsNullOrEmpty(pName) || projParams.ContainsKey(pName)) continue;

                bool isCustom = p.IsShared ||
                    (p.Definition is InternalDefinition idef && idef.BuiltInParameter == BuiltInParameter.INVALID);
                bool isAgr = pName.StartsWith("RUS_", StringComparison.OrdinalIgnoreCase) ||
                    pName.IndexOf("МССК", StringComparison.OrdinalIgnoreCase) >= 0;

                if (isCustom || isAgr || (hasExtra && MatchesExtraParam(pName, extraParams)))
                {
                    var val = ReadPulledParameterValue(p);
                    if (val != null)
                        projParams[pName] = val;
                }
            }

            if (projParams.Count == 0)
                return null;

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["parameters"] = projParams
            };
        }

        private static void PullFromDocument(
            Document targetDoc,
            CoordContext ctx,
            Transform linkXf,
            Dictionary<string, object> linkMeta,
            HashSet<string> cats,
            bool trackedOnly,
            bool includeInserts,
            bool insertsAsInstances,
            bool includeQuantities,
            IList<string> extraParams,
            List<object> outElements,
            List<object> outDiagnostics,
            List<object> outSystemTypes,
            HashSet<string> seenSystemTypeNames,
            ref bool pulledAnyMep)
        {
            bool Want(string name) => cats.Contains("all") || cats.Contains(name);
            bool isLink = linkMeta != null;
            string linkSlug = isLink ? SlugifyKey(Convert.ToString(linkMeta["link_name"])) : null;

            XYZ XfPt(XYZ pt) => (linkXf != null && !linkXf.IsIdentity) ? linkXf.OfPoint(pt) : pt;
            XYZ XfVec(XYZ v) => (v != null && linkXf != null && !linkXf.IsIdentity) ? linkXf.OfVector(v) : v;

            var elementSyncKeys = new Dictionary<long, string>();
            var emittedInsertElementIds = new HashSet<long>();
            var emittedMepEquipmentIds = new HashSet<long>();
            var emittedRampIds = new HashSet<long>();

            Dictionary<string, object> Wrap(Element el, string kind, TrackRecord track, Dictionary<string, object> fields)
            {
                var obj = BuildPulledBase(el, kind, track, fields, extraParams, includeQuantities);
                if (isLink)
                {
                    obj["sync_key"] = $"link/{linkSlug}/{kind}/{el.Id.Value}";
                    obj["link_source"] = new Dictionary<string, object>(linkMeta, StringComparer.Ordinal);
                }
                elementSyncKeys[el.Id.Value] = JsonCodec.GetString(obj, "sync_key", string.Empty);
                return obj;
            }

            if (Want("Levels") && !isLink)
            {
                foreach (Level lvl in new FilteredElementCollector(targetDoc).OfClass(typeof(Level)))
                {
                    var track = ElementTracker.TryRead(lvl);
                    if (trackedOnly && track == null) continue;
                    outElements.Add(Wrap(lvl, "level", track, new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = lvl.Name,
                        ["elevation"] = ctx.FromFeet(lvl.ProjectElevation - ctx.OriginFeet.Z)
                    }));
                }
            }

            if (Want("Grids"))
            {
                foreach (Grid g in new FilteredElementCollector(targetDoc).OfClass(typeof(Grid)))
                {
                    var track = ElementTracker.TryRead(g);
                    if (trackedOnly && track == null) continue;
                    outElements.Add(Wrap(g, "grid", track, new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = g.Name,
                        ["curve"] = GeometryConverter.FromRevitCurve(g.Curve, ctx, linkXf)
                    }));
                }
            }

            if (Want("Walls"))
            {
                foreach (Wall w in new FilteredElementCollector(targetDoc).OfClass(typeof(Wall)))
                {
                    var track = ElementTracker.TryRead(w);
                    if (trackedOnly && track == null) continue;
                    if (!(w.Location is LocationCurve lc) || lc.Curve == null) continue;

                    var baseLvl = targetDoc.GetElement(w.LevelId) as Level;
                    var topLvlId = w.get_Parameter(BuiltInParameter.WALL_HEIGHT_TYPE)?.AsElementId();
                    var topLvl = (topLvlId != null && topLvlId != ElementId.InvalidElementId) ? targetDoc.GetElement(topLvlId) as Level : null;
                    double baseOffsetFt = w.get_Parameter(BuiltInParameter.WALL_BASE_OFFSET)?.AsDouble() ?? 0.0;
                    double topOffsetFt = w.get_Parameter(BuiltInParameter.WALL_TOP_OFFSET)?.AsDouble() ?? 0.0;
                    double heightFt = w.get_Parameter(BuiltInParameter.WALL_USER_HEIGHT_PARAM)?.AsDouble() ?? 0.0;
                    if (topLvl != null && baseLvl != null)
                    {
                        double constrainedFt = (topLvl.ProjectElevation + topOffsetFt) - (baseLvl.ProjectElevation + baseOffsetFt);
                        if (constrainedFt > 1e-4)
                            heightFt = constrainedFt;
                    }
                    double thicknessMm = Math.Round(UnitUtils.ConvertFromInternalUnits(w.Width, UnitTypeId.Millimeters), 1);

                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = baseLvl?.Name ?? string.Empty,
                        ["top_level"] = topLvl?.Name,
                        ["height"] = ctx.FromFeet(heightFt),
                        ["thickness_mm"] = thicknessMm,
                        ["base_offset"] = ctx.FromFeet(baseOffsetFt),
                        ["top_offset"] = ctx.FromFeet(topOffsetFt),
                        ["type_name"] = w.WallType?.Name ?? string.Empty,
                        ["structural"] = w.StructuralUsage != Autodesk.Revit.DB.Structure.StructuralWallUsage.NonBearing,
                        ["flipped"] = w.Flipped,
                        ["curve"] = GeometryConverter.FromRevitCurve(lc.Curve, ctx, linkXf)
                    };

                    var curtain = BimBuilder.ReadCurtainForPull(w, ctx, extraParams, track?.SyncKey);
                    if (curtain != null)
                        fields["curtain"] = curtain;

                    if (includeInserts)
                    {
                        var inserts = ExtractWallInserts(targetDoc, w, ctx, linkXf);
                        if (inserts.Count > 0)
                            fields["inserts"] = inserts;
                    }

                    var wallObj = Wrap(w, "wall", track, fields);
                    var wallSyncKey = JsonCodec.GetString(wallObj, "sync_key", string.Empty);
                    outElements.Add(wallObj);

                    if (insertsAsInstances)
                    {
                        IList<ElementId> insIds = null;
                        try { insIds = w.FindInserts(true, false, true, true); } catch { }
                        if (insIds != null && insIds.Count > 0)
                        {
                            foreach (var insId in insIds)
                            {
                                var insEl = targetDoc.GetElement(insId);
                                if (!(insEl is FamilyInstance fi) || !(fi.Location is LocationPoint flp))
                                    continue;

                                var fiTrack = ElementTracker.TryRead(fi);
                                if (trackedOnly && fiTrack == null) continue;
                                if (!emittedInsertElementIds.Add(fi.Id.Value)) continue;

                                try
                                {
                                    var fiLvl = (targetDoc.GetElement(fi.LevelId) as Level) ?? baseLvl;
                                    var insFields = new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["host_sync_key"] = wallSyncKey,
                                        ["family_name"] = fi.Symbol?.FamilyName ?? string.Empty,
                                        ["type_name"] = fi.Symbol?.Name ?? string.Empty,
                                        ["level"] = fiLvl?.Name ?? string.Empty,
                                        ["location"] = ctx.FromRevitXyz(XfPt(flp.Point))
                                    };

                                    if (TryExtractFamilyInstanceRotationRad(fi, flp, out double insRotRad, out _))
                                    {
                                        insFields["rotation_deg"] = NormalizePullRotationDeg(insRotRad, ctx, linkXf);
                                    }
                                    else
                                    {
                                        RecordPullRotationWarning(outDiagnostics, fi, "wall_insert");
                                    }

                                    XYZ rawFacing = TryGetOrientationSafe(() => fi.FacingOrientation);
                                    var facing = rawFacing != null ? ctx.FromRevitVector(XfVec(rawFacing)) : null;
                                    if (facing != null) insFields["facing"] = facing;
                                    XYZ rawHand = TryGetOrientationSafe(() => fi.HandOrientation);
                                    var hand = rawHand != null ? ctx.FromRevitVector(XfVec(rawHand)) : null;
                                    if (hand != null) insFields["hand"] = hand;
                                    var insCell = BimBuilder.ReadCellForPull(fi);
                                    if (insCell != null) insFields["cell"] = insCell;

                                    outElements.Add(Wrap(fi, "family_instance", fiTrack, insFields));
                                }
                                catch (Exception ex)
                                {
                                    RecordPullElementSkippedWarning(outDiagnostics, fi, "wall_insert", ex);
                                }
                            }
                        }
                    }
                }
            }

            if (Want("Floors"))
            {
                foreach (Floor f in new FilteredElementCollector(targetDoc).OfClass(typeof(Floor)))
                {
                    // Floors tagged as IfcRamp are pulled as kind="ramp" when Ramps are requested
                    if (Want("Ramps") &&
                        string.Equals(f.get_Parameter(BuiltInParameter.IFC_EXPORT_ELEMENT_AS)?.AsString()?.Trim(), "IfcRamp", StringComparison.OrdinalIgnoreCase))
                        continue;

                    var track = ElementTracker.TryRead(f);
                    if (trackedOnly && track == null) continue;
                    var lvl = targetDoc.GetElement(f.LevelId) as Level;
                    var (outerLoop, openingLoops) = ExtractSketchLoops(targetDoc, f.SketchId, ctx, linkXf);
                    double offsetFt = f.get_Parameter(BuiltInParameter.FLOOR_HEIGHTABOVELEVEL_PARAM)?.AsDouble() ?? 0.0;
                    bool structural = (f.get_Parameter(BuiltInParameter.FLOOR_PARAM_IS_STRUCTURAL)?.AsInteger() ?? 0) != 0;

                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["type_name"] = f.FloorType?.Name ?? string.Empty,
                        ["offset"] = ctx.FromFeet(offsetFt),
                        ["structural"] = structural,
                        ["boundary"] = outerLoop
                    };
                    if (openingLoops.Count > 0)
                        fields["openings"] = openingLoops;
                    outElements.Add(Wrap(f, "floor", track, fields));
                }
            }

            if (Want("Ceilings"))
            {
                foreach (Ceiling c in new FilteredElementCollector(targetDoc).OfClass(typeof(Ceiling)))
                {
                    var track = ElementTracker.TryRead(c);
                    if (trackedOnly && track == null) continue;
                    var lvl = targetDoc.GetElement(c.LevelId) as Level;
                    var (outerLoop, openingLoops) = ExtractSketchLoops(targetDoc, c.SketchId, ctx, linkXf);
                    if (outerLoop.Count == 0) continue;

                    var typeEl = targetDoc.GetElement(c.GetTypeId());
                    double offsetFt = c.get_Parameter(BuiltInParameter.CEILING_HEIGHTABOVELEVEL_PARAM)?.AsDouble() ?? 0.0;

                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["type_name"] = typeEl?.Name ?? string.Empty,
                        ["offset"] = ctx.FromFeet(offsetFt),
                        ["boundary"] = outerLoop
                    };
                    if (openingLoops.Count > 0)
                        fields["openings"] = openingLoops;
                    outElements.Add(Wrap(c, "ceiling", track, fields));
                }
            }

            if (Want("Roofs"))
            {
                foreach (FootPrintRoof r in new FilteredElementCollector(targetDoc).OfClass(typeof(FootPrintRoof)))
                {
                    var track = ElementTracker.TryRead(r);
                    if (trackedOnly && track == null) continue;
                    var lvlId = r.LevelId;
                    if (lvlId == null || lvlId == ElementId.InvalidElementId)
                        lvlId = r.get_Parameter(BuiltInParameter.ROOF_BASE_LEVEL_PARAM)?.AsElementId();
                    var lvl = (lvlId != null && lvlId != ElementId.InvalidElementId) ? targetDoc.GetElement(lvlId) as Level : null;

                    var sketchId = r.GetDependentElements(new ElementClassFilter(typeof(Sketch))).FirstOrDefault();
                    var (outerLoop, openingLoops) = (sketchId != null && sketchId != ElementId.InvalidElementId)
                        ? ExtractSketchLoops(targetDoc, sketchId, ctx, linkXf)
                        : (new List<object>(), new List<object>());
                    if (outerLoop.Count == 0) continue;

                    double offsetFt = r.get_Parameter(BuiltInParameter.ROOF_LEVEL_OFFSET_PARAM)?.AsDouble() ?? 0.0;
                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["type_name"] = r.RoofType?.Name ?? string.Empty,
                        ["offset"] = ctx.FromFeet(offsetFt),
                        ["boundary"] = outerLoop
                    };
                    if (openingLoops.Count > 0)
                        fields["openings"] = openingLoops;

                    double? slopeDeg = TryExtractRoofSlopeDeg(targetDoc, r, sketchId);
                    if (slopeDeg.HasValue && slopeDeg.Value > 0.0)
                        fields["slope_deg"] = slopeDeg.Value;

                    outElements.Add(Wrap(r, "roof", track, fields));
                }
            }

            if (Want("Toposolids"))
            {
                foreach (Toposolid ts in new FilteredElementCollector(targetDoc).OfClass(typeof(Toposolid)))
                {
                    var track = ElementTracker.TryRead(ts);
                    if (trackedOnly && track == null) continue;
                    var lvl = targetDoc.GetElement(ts.LevelId) as Level;
                    var (outerLoop, openingLoops) = ExtractSketchLoops(targetDoc, ts.SketchId, ctx, linkXf);
                    if (outerLoop.Count == 0) continue;
                    var typeEl = targetDoc.GetElement(ts.GetTypeId());
                    double offsetFt = ts.get_Parameter(BuiltInParameter.TOPOSOLID_HEIGHTABOVELEVEL_PARAM)?.AsDouble() ?? 0.0;
                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["type_name"] = typeEl?.Name ?? string.Empty,
                        ["offset"] = ctx.FromFeet(offsetFt),
                        ["boundary"] = outerLoop
                    };
                    if (openingLoops.Count > 0)
                        fields["openings"] = openingLoops;
                    if (typeEl is ToposolidType tt)
                        BimBuilder.AddOwnToposolidThickness(tt, fields);

                    try
                    {
                        var sse = ts.GetSlabShapeEditor();
                        if (sse != null && sse.IsEnabled)
                        {
                            var rawVertsFt = new List<(double X, double Y, double Z)>();
                            var transformedVerts = new List<XYZ>();
                            bool hasNonCorner = false;
                            foreach (SlabShapeVertex v in sse.SlabShapeVertices)
                            {
                                if (v == null || !v.IsValidObject || v.VertexType == SlabShapeVertexType.Invalid)
                                    continue;
                                var p = v.Position;
                                rawVertsFt.Add((p.X, p.Y, p.Z));
                                transformedVerts.Add(XfPt(p));
                                if (v.VertexType == SlabShapeVertexType.Interior || v.VertexType == SlabShapeVertexType.Edge)
                                    hasNonCorner = true;
                            }

                            var rawSplitLinesDoc = new List<((double X, double Y) Start, (double X, double Y) End)>();
                            foreach (SlabShapeCrease crease in sse.SlabShapeCreases)
                            {
                                if (crease == null || crease.CreaseType != SlabShapeCreaseType.UserDrawn)
                                    continue;
                                XYZ p0 = null, p1 = null;
                                if (crease.EndPoints != null && crease.EndPoints.Size >= 2)
                                {
                                    p0 = crease.EndPoints.get_Item(0)?.Position;
                                    p1 = crease.EndPoints.get_Item(1)?.Position;
                                }
                                if ((p0 == null || p1 == null) && crease.Curve != null && crease.Curve.IsBound)
                                {
                                    p0 = crease.Curve.GetEndPoint(0);
                                    p1 = crease.Curve.GetEndPoint(1);
                                }
                                if (p0 == null || p1 == null)
                                    continue;
                                var q0 = ctx.FromRevitXyz(XfPt(p0));
                                var q1 = ctx.FromRevitXyz(XfPt(p1));
                                rawSplitLinesDoc.Add((
                                    (Convert.ToDouble(q0[0]), Convert.ToDouble(q0[1])),
                                    (Convert.ToDouble(q1[0]), Convert.ToDouble(q1[1]))));
                            }

                            var canonicalSplitLines = BimBuilder.CanonicalizePulledSplitLines(rawSplitLinesDoc);
                            if (canonicalSplitLines.Count > 0)
                            {
                                var slOut = new List<object>(canonicalSplitLines.Count);
                                foreach (var sl in canonicalSplitLines)
                                {
                                    slOut.Add(new List<object>
                                    {
                                        new List<object> { sl.Start.X, sl.Start.Y },
                                        new List<object> { sl.End.X, sl.End.Y }
                                    });
                                }
                                fields["split_lines"] = slOut;
                            }

                            double flatZFt = (lvl?.ProjectElevation ?? 0.0) + offsetFt;
                            if (BimBuilder.ShouldEmitPulledToposolidPoints(
                                rawVertsFt, flatZFt, hasNonCorner, canonicalSplitLines.Count > 0))
                            {
                                var pulledPts = new List<(double X, double Y, double Z, List<object> Json)>(transformedVerts.Count);
                                foreach (var pt in transformedVerts)
                                {
                                    var docPt = ctx.FromRevitXyz(pt);
                                    pulledPts.Add((
                                        Convert.ToDouble(docPt[0]),
                                        Convert.ToDouble(docPt[1]),
                                        Convert.ToDouble(docPt[2]),
                                        docPt));
                                }
                                pulledPts.Sort((a, b) =>
                                {
                                    int cmp = a.X.CompareTo(b.X);
                                    if (cmp != 0) return cmp;
                                    cmp = a.Y.CompareTo(b.Y);
                                    if (cmp != 0) return cmp;
                                    return a.Z.CompareTo(b.Z);
                                });
                                fields["points"] = pulledPts.Select(p => (object)p.Json).ToList();
                            }
                        }
                    }
                    catch { }

                    outElements.Add(Wrap(ts, "toposolid", track, fields));
                }
            }

            if (Want("Columns"))
            {
                var colFilter = new ElementMulticategoryFilter(new[] { BuiltInCategory.OST_StructuralColumns, BuiltInCategory.OST_Columns });
                foreach (FamilyInstance fi in new FilteredElementCollector(targetDoc).OfClass(typeof(FamilyInstance)).WherePasses(colFilter))
                {
                    var track = ElementTracker.TryRead(fi);
                    if (trackedOnly && track == null) continue;
                    var lvl = targetDoc.GetElement(fi.LevelId) as Level;
                    var topLvlId = fi.get_Parameter(BuiltInParameter.FAMILY_TOP_LEVEL_PARAM)?.AsElementId();
                    var topLvl = (topLvlId != null && topLvlId != ElementId.InvalidElementId) ? targetDoc.GetElement(topLvlId) as Level : null;
                    var topOffParam = fi.get_Parameter(BuiltInParameter.FAMILY_TOP_LEVEL_OFFSET_PARAM);
                    double? topOffsetDoc = topOffParam != null ? (double?)ctx.FromFeet(topOffParam.AsDouble()) : null;
                    bool isStructuralCol = fi.Category?.Id.Value == (long)BuiltInCategory.OST_StructuralColumns;

                    if (fi.Location is LocationPoint lp)
                    {
                        try
                        {
                            var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["level"] = lvl?.Name ?? string.Empty,
                                ["base_point"] = ctx.FromRevitXyz(XfPt(lp.Point)),
                                ["structural"] = isStructuralCol,
                                ["family_name"] = fi.Symbol?.FamilyName ?? string.Empty,
                                ["type_name"] = fi.Symbol?.Name ?? string.Empty
                            };
                            if (TryExtractFamilyInstanceRotationRad(fi, lp, out double colRotRad, out _))
                                fields["rotation_deg"] = NormalizePullRotationDeg(colRotRad, ctx, linkXf);
                            else
                                RecordPullRotationWarning(outDiagnostics, fi, "column");
                            ApplyPulledColumnTopFields(fields, topLvl?.Name, topOffsetDoc);
                            BimBuilder.AddOwnColumnSection(fi.Symbol, fields);
                            outElements.Add(Wrap(fi, "column", track, fields));
                        }
                        catch (Exception ex)
                        {
                            RecordPullElementSkippedWarning(outDiagnostics, fi, "column", ex);
                        }
                    }
                    else if (fi.Location is LocationCurve colLc && colLc.Curve != null)
                    {
                        double bendRad = fi.get_Parameter(BuiltInParameter.STRUCTURAL_BEND_DIR_ANGLE)?.AsDouble() ?? 0.0;
                        var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["level"] = lvl?.Name ?? string.Empty,
                            ["base_point"] = ctx.FromRevitXyz(XfPt(colLc.Curve.GetEndPoint(0))),
                            ["top_point"] = ctx.FromRevitXyz(XfPt(colLc.Curve.GetEndPoint(1))),
                            ["rotation_deg"] = Math.Round(bendRad * 180.0 / Math.PI, 4),
                            ["structural"] = isStructuralCol,
                            ["family_name"] = fi.Symbol?.FamilyName ?? string.Empty,
                            ["type_name"] = fi.Symbol?.Name ?? string.Empty
                        };
                        ApplyPulledColumnTopFields(fields, topLvl?.Name, topOffsetDoc);
                        BimBuilder.AddOwnColumnSection(fi.Symbol, fields);
                        outElements.Add(Wrap(fi, "column", track, fields));
                    }
                }
            }

            if (Want("Beams"))
            {
                foreach (FamilyInstance fi in new FilteredElementCollector(targetDoc).OfClass(typeof(FamilyInstance)).OfCategory(BuiltInCategory.OST_StructuralFraming))
                {
                    var track = ElementTracker.TryRead(fi);
                    if (trackedOnly && track == null) continue;
                    if (!(fi.Location is LocationCurve lc) || lc.Curve == null) continue;
                    var lvl = targetDoc.GetElement(fi.LevelId) as Level;
                    outElements.Add(Wrap(fi, "beam", track, new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["curve"] = GeometryConverter.FromRevitCurve(lc.Curve, ctx, linkXf),
                        ["family_name"] = fi.Symbol?.FamilyName ?? string.Empty,
                        ["type_name"] = fi.Symbol?.Name ?? string.Empty
                    }));
                }
            }

            if (Want("Stairs"))
            {
                foreach (Stairs st in new FilteredElementCollector(targetDoc).OfClass(typeof(Stairs)))
                {
                    var track = ElementTracker.TryRead(st);
                    if (trackedOnly && track == null) continue;

                    var baseLvlId = st.get_Parameter(BuiltInParameter.STAIRS_BASE_LEVEL_PARAM)?.AsElementId();
                    var topLvlId = st.get_Parameter(BuiltInParameter.STAIRS_TOP_LEVEL_PARAM)?.AsElementId();
                    var baseLvl = (baseLvlId != null && baseLvlId != ElementId.InvalidElementId) ? targetDoc.GetElement(baseLvlId) as Level : null;
                    var topLvl = (topLvlId != null && topLvlId != ElementId.InvalidElementId) ? targetDoc.GetElement(topLvlId) as Level : null;
                    var typeEl = targetDoc.GetElement(st.GetTypeId());

                    double baseOffsetFt = st.get_Parameter(BuiltInParameter.STAIRS_BASE_OFFSET)?.AsDouble() ?? 0.0;
                    double topOffsetFt = st.get_Parameter(BuiltInParameter.STAIRS_TOP_OFFSET)?.AsDouble() ?? 0.0;

                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = baseLvl?.Name ?? string.Empty,
                        ["type_name"] = typeEl?.Name ?? string.Empty,
                        ["base_offset"] = ctx.FromFeet(baseOffsetFt),
                        ["top_offset"] = ctx.FromFeet(topOffsetFt),
                        ["height"] = ctx.FromFeet(st.Height),
                        ["riser_count"] = st.ActualRisersNumber,
                        ["tread_depth"] = ctx.FromFeet(st.ActualTreadDepth)
                    };
                    if (topLvl != null && !string.IsNullOrEmpty(topLvl.Name))
                        fields["top_level"] = topLvl.Name;
                    if (typeEl is StairsType stairsType &&
                        targetDoc.GetElement(stairsType.RunType) is StairsRunType runType && runType.IsMonolithic)
                        fields["waist_thickness"] = ctx.FromFeet(runType.StructuralDepth);

                    // Revit counts run and landing elevations from the stairs base and may draw their curves there.
                    // In the IR both the elevation and the points are absolute.
                    double PartZ(double relativeFt) => st.BaseElevation + relativeFt;
                    object PartElevation(double relativeFt) =>
                        ((IList<object>)ctx.FromRevitXyz(XfPt(new XYZ(0.0, 0.0, PartZ(relativeFt)))))[2];
                    Transform PartXf(Curve c, double relativeFt)
                    {
                        var lift = Transform.CreateTranslation(new XYZ(0.0, 0.0, PartZ(relativeFt) - c.GetEndPoint(0).Z));
                        return linkXf == null ? lift : linkXf.Multiply(lift);
                    }

                    var pulledRuns = new List<object>();
                    double? firstRunWidth = null;
                    try
                    {
                        var runIds = st.GetStairsRuns();
                        if (runIds != null)
                        {
                            foreach (var rid in runIds)
                            {
                                if (!(targetDoc.GetElement(rid) is StairsRun run)) continue;
                                double runW = ctx.FromFeet(run.ActualRunWidth);
                                if (!firstRunWidth.HasValue && run.ActualRunWidth > 1e-4)
                                    firstRunWidth = runW;

                                var runDict = new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["type"] = run.StairsRunStyle == StairsRunStyle.Sketched ? "sketched" : "straight",
                                    ["width"] = runW,
                                    ["riser_count"] = run.ActualRisersNumber,
                                    ["base_elevation"] = PartElevation(run.BaseElevation)
                                };

                                var runPath = run.GetStairsPath();
                                if (runPath != null)
                                {
                                    var pathCurves = runPath.ToList();
                                    if (run.StairsRunStyle == StairsRunStyle.Straight && pathCurves.Count > 0)
                                    {
                                        var pathXf = PartXf(pathCurves[0], run.BaseElevation);
                                        runDict["start"] = ctx.FromRevitXyz(pathXf.OfPoint(pathCurves[0].GetEndPoint(0)));
                                        runDict["end"] = ctx.FromRevitXyz(pathXf.OfPoint(pathCurves[pathCurves.Count - 1].GetEndPoint(1)));
                                    }
                                    else if (pathCurves.Count > 0)
                                    {
                                        runDict["path"] = pathCurves.Select(c => (object)GeometryConverter.FromRevitCurve(c, ctx, PartXf(c, run.BaseElevation))).ToList();
                                    }
                                }

                                if (run.StairsRunStyle == StairsRunStyle.Sketched)
                                {
                                    var runBnd = run.GetFootprintBoundary();
                                    if (runBnd != null)
                                        runDict["boundary"] = runBnd.Select(c => (object)GeometryConverter.FromRevitCurve(c, ctx, PartXf(c, run.BaseElevation))).ToList();
                                }

                                pulledRuns.Add(runDict);
                            }
                        }
                    }
                    catch { }

                    if (firstRunWidth.HasValue)
                        fields["width"] = firstRunWidth.Value;
                    if (pulledRuns.Count > 0)
                        fields["runs"] = pulledRuns;

                    var pulledLandings = new List<object>();
                    try
                    {
                        var landIds = st.GetStairsLandings();
                        if (landIds != null)
                        {
                            foreach (var lid in landIds)
                            {
                                if (!(targetDoc.GetElement(lid) is StairsLanding landing)) continue;
                                var bndLoop = landing.GetFootprintBoundary();
                                if (bndLoop == null) continue;
                                var bndCurves = bndLoop.Select(c => (object)GeometryConverter.FromRevitCurve(c, ctx, PartXf(c, landing.BaseElevation))).ToList();
                                if (bndCurves.Count == 0) continue;

                                pulledLandings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["elevation"] = PartElevation(landing.BaseElevation),
                                    ["thickness"] = ctx.FromFeet(landing.Thickness),
                                    ["boundary"] = bndCurves
                                });
                            }
                        }
                    }
                    catch { }
                    if (pulledLandings.Count > 0)
                        fields["landings"] = pulledLandings;

                    outElements.Add(Wrap(st, "stair", track, fields));
                }
            }

            if (Want("Ramps"))
            {
                // 1) Sloped Floor ramps exported as IfcRamp
                foreach (Floor f in new FilteredElementCollector(targetDoc).OfClass(typeof(Floor)))
                {
                    if (!string.Equals(f.get_Parameter(BuiltInParameter.IFC_EXPORT_ELEMENT_AS)?.AsString()?.Trim(), "IfcRamp", StringComparison.OrdinalIgnoreCase))
                        continue;
                    var track = ElementTracker.TryRead(f);
                    if (trackedOnly && track == null) continue;

                    var lvl = targetDoc.GetElement(f.LevelId) as Level;
                    double levelElevFt = lvl?.ProjectElevation ?? 0.0;
                    double offsetFt = f.get_Parameter(BuiltInParameter.FLOOR_HEIGHTABOVELEVEL_PARAM)?.AsDouble() ?? 0.0;
                    double floorBaseZFt = levelElevFt + offsetFt;
                    var (outerLoop, _) = ExtractSketchLoops(targetDoc, f.SketchId, ctx, linkXf);

                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["type_name"] = f.FloorType?.Name ?? string.Empty,
                        ["representation"] = "sloped_floor"
                    };

                    var thicknessFt = BimBuilder.GetFloorTypeThicknessFt(f.FloorType);
                    if (thicknessFt.HasValue && thicknessFt.Value > 1e-6)
                        fields["thickness"] = ctx.FromFeet(thicknessFt.Value);

                    BimBuilder.PulledRampGeometry pulledGeom = null;
                    if (targetDoc.GetElement(f.SketchId) is Sketch rampSketch)
                    {
                        var boundaryVertsFt = ExtractSketchOuterBoundaryVerticesFt(rampSketch, out bool allEdgesStraight);
                        if (boundaryVertsFt.Count >= 3 &&
                            TryExtractFloorSlopeArrow(
                                targetDoc,
                                f,
                                rampSketch,
                                floorBaseZFt,
                                boundaryVertsFt,
                                out var arrowTailFt,
                                out var arrowHeadFt,
                                out double tailZFt,
                                out double signedSlopeTan))
                        {
                            pulledGeom = BimBuilder.ExtractPulledRampGeometry(
                                boundaryVertsFt,
                                allEdgesStraight,
                                arrowTailFt,
                                arrowHeadFt,
                                tailZFt,
                                signedSlopeTan,
                                levelElevFt);
                        }
                    }

                    if (pulledGeom != null)
                    {
                        var startPt = XfPt(new XYZ(pulledGeom.StartFt.X, pulledGeom.StartFt.Y, pulledGeom.StartFt.Z));
                        var endPt = XfPt(new XYZ(pulledGeom.EndFt.X, pulledGeom.EndFt.Y, pulledGeom.EndFt.Z));
                        fields["base_offset"] = ctx.FromFeet(pulledGeom.EffectiveBaseOffsetFt);
                        fields["width"] = ctx.FromFeet(pulledGeom.WidthFt);
                        fields["height"] = ctx.FromFeet(pulledGeom.HeightFt);
                        fields["slope"] = Math.Round(pulledGeom.SlopeTan, 6);
                        fields["start"] = ctx.FromRevitXyz(startPt);
                        fields["end"] = ctx.FromRevitXyz(endPt);
                        fields["curve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["type"] = "line",
                            ["start"] = ctx.FromRevitXyz(startPt),
                            ["end"] = ctx.FromRevitXyz(endPt)
                        };
                        if (!pulledGeom.IsRectangle)
                        {
                            fields["boundary"] = outerLoop;
                            fields["slope_arrow"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["type"] = "line",
                                ["start"] = ctx.FromRevitXyz(startPt),
                                ["end"] = ctx.FromRevitXyz(endPt)
                            };
                        }
                    }
                    else
                    {
                        fields["base_offset"] = ctx.FromFeet(offsetFt);
                        fields["boundary"] = outerLoop;
                        var slopeP = f.get_Parameter(BuiltInParameter.ROOF_SLOPE);
                        if (slopeP != null && slopeP.HasValue && Math.Abs(slopeP.AsDouble()) > 1e-6)
                            fields["slope"] = Math.Round(slopeP.AsDouble(), 6);
                    }

                    emittedRampIds.Add(f.Id.Value);
                    outElements.Add(Wrap(f, "ramp", track, fields));
                }

                // 2) Native OST_Ramps elements (including DirectShape ramps)
                foreach (Element rEl in new FilteredElementCollector(targetDoc).OfCategory(BuiltInCategory.OST_Ramps).WhereElementIsNotElementType())
                {
                    if (emittedRampIds.Contains(rEl.Id.Value)) continue;
                    var track = ElementTracker.TryRead(rEl);
                    if (trackedOnly && track == null) continue;

                    var lvl = (rEl.LevelId != null && rEl.LevelId != ElementId.InvalidElementId) ? targetDoc.GetElement(rEl.LevelId) as Level : null;
                    var typeEl = (rEl.GetTypeId() != null && rEl.GetTypeId() != ElementId.InvalidElementId) ? targetDoc.GetElement(rEl.GetTypeId()) : null;
                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["type_name"] = typeEl?.Name ?? string.Empty,
                        ["representation"] = "direct_shape"
                    };

                    bool decodedSpec = false;
                    var rampSpecJson = ElementTracker.TryReadRampSpec(rEl);
                    if (!string.IsNullOrEmpty(rampSpecJson))
                    {
                        try
                        {
                            var specDict = JsonCodec.DeserializeObject(rampSpecJson);
                            var deltaFt = (0.0, 0.0, 0.0);
                            bool boundsOk = true;
                            if (specDict.TryGetValue("bbox_min_ft", out var bMinObj) && bMinObj is IList<object> bMinList && bMinList.Count == 3 &&
                                specDict.TryGetValue("bbox_max_ft", out var bMaxObj) && bMaxObj is IList<object> bMaxList && bMaxList.Count == 3)
                            {
                                var curBb = rEl.get_BoundingBox(null);
                                if (curBb != null)
                                {
                                    boundsOk = BimBuilder.TryComputeRampSpecTranslationDelta(
                                        (Convert.ToDouble(bMinList[0]), Convert.ToDouble(bMinList[1]), Convert.ToDouble(bMinList[2])),
                                        (Convert.ToDouble(bMaxList[0]), Convert.ToDouble(bMaxList[1]), Convert.ToDouble(bMaxList[2])),
                                        (curBb.Min.X, curBb.Min.Y, curBb.Min.Z),
                                        (curBb.Max.X, curBb.Max.Y, curBb.Max.Z),
                                        out deltaFt);
                                }
                            }
                            if (boundsOk)
                            {
                                decodedSpec = BimBuilder.DecodeDirectShapeRampSpecToFields(
                                    specDict,
                                    deltaFt,
                                    pt => ctx.FromRevitXyz(XfPt(new XYZ(pt.X, pt.Y, pt.Z))),
                                    ctx.FromFeet,
                                    fields);
                            }
                        }
                        catch { }
                    }

                    if (!decodedSpec)
                    {
                        var meshDict = ExtractElementMesh(rEl, ctx, linkXf);
                        if (meshDict != null)
                            fields["mesh"] = meshDict;
                    }

                    emittedRampIds.Add(rEl.Id.Value);
                    outElements.Add(Wrap(rEl, "ramp", track, fields));
                }
            }

            if (Want("Railings"))
            {
                foreach (Railing rl in new FilteredElementCollector(targetDoc).OfClass(typeof(Railing)))
                {
                    var track = ElementTracker.TryRead(rl);
                    if (trackedOnly && track == null) continue;

                    var lvl = targetDoc.GetElement(rl.LevelId) as Level;
                    var typeEl = targetDoc.GetElement(rl.GetTypeId());
                    double baseOffsetFt = rl.get_Parameter(BuiltInParameter.STAIRS_RAILING_HEIGHT_OFFSET)?.AsDouble() ?? 0.0;

                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["type_name"] = typeEl?.Name ?? string.Empty,
                        ["base_offset"] = ctx.FromFeet(baseOffsetFt)
                    };
                    if (rl.Flipped)
                        fields["flip"] = true;

                    if (typeEl is RailingType railingTypeEl &&
                        !string.IsNullOrEmpty(railingTypeEl.Name) &&
                        !seenSystemTypeNames.Contains("railing:" + railingTypeEl.Name) &&
                        BimBuilder.TryBuildPulledRailingSystemType(targetDoc, railingTypeEl, out var pulledSysType))
                    {
                        seenSystemTypeNames.Add("railing:" + railingTypeEl.Name);
                        outSystemTypes.Add(pulledSysType);
                    }

                    try
                    {
                        var rPath = rl.GetPath();
                        if (rPath != null)
                        {
                            var pathCurves = rPath.Select(c => (object)GeometryConverter.FromRevitCurve(c, ctx, linkXf)).ToList();
                            if (pathCurves.Count > 0)
                                fields["path"] = pathCurves;
                        }
                    }
                    catch { }

                    if (rl.HasHost && rl.HostId != null && rl.HostId != ElementId.InvalidElementId)
                    {
                        var hostEl = targetDoc.GetElement(rl.HostId);
                        var hostSyncKey = ResolvePulledHostSyncKey(hostEl, elementSyncKeys, isLink, linkSlug);
                        if (!string.IsNullOrEmpty(hostSyncKey))
                            fields["host_sync_key"] = hostSyncKey;
                    }

                    outElements.Add(Wrap(rl, "railing", track, fields));
                }
            }

            if (Want("Openings"))
            {
                foreach (Opening op in new FilteredElementCollector(targetDoc).OfClass(typeof(Opening)))
                {
                    var track = ElementTracker.TryRead(op);
                    if (trackedOnly && track == null) continue;

                    var boundary = ExtractOpeningBoundary(op, ctx, linkXf);
                    if (boundary.Count == 0) continue;

                    var hostSyncKey = ResolvePulledHostSyncKey(op.Host, elementSyncKeys, isLink, linkSlug);
                    if (string.IsNullOrEmpty(hostSyncKey)) continue;

                    outElements.Add(Wrap(op, "opening", track, new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["host_sync_key"] = hostSyncKey,
                        ["boundary"] = boundary
                    }));
                }
            }

            if (Want("DirectShapes"))
            {
                foreach (DirectShape ds in new FilteredElementCollector(targetDoc).OfClass(typeof(DirectShape)))
                {
                    if (emittedRampIds.Contains(ds.Id.Value)) continue;
                    var track = ElementTracker.TryRead(ds);
                    if (trackedOnly && track == null) continue;
                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = ds.Name ?? string.Empty,
                        ["category"] = ds.Category != null ? ((BuiltInCategory)ds.Category.Id.Value).ToString() : "OST_GenericModel"
                    };
                    var meshDict = ExtractElementMesh(ds, ctx, linkXf);
                    if (BimBuilder.IsPropertyLine(ds) && TryBuildPulledPropertyLine(ds, meshDict, ctx, out var plotFields))
                    {
                        outElements.Add(Wrap(ds, "property_line", track, plotFields));
                        continue;
                    }
                    if (meshDict != null)
                        fields["mesh"] = meshDict;
                    outElements.Add(Wrap(ds, "direct_shape", track, fields));
                }
            }

            if (Want("Pipes"))
            {
                foreach (Element el in new FilteredElementCollector(targetDoc).OfCategory(BuiltInCategory.OST_PipeCurves).WhereElementIsNotElementType())
                {
                    if (!(el is Pipe pipe)) continue;
                    var track = ElementTracker.TryRead(pipe);
                    if (trackedOnly && track == null) continue;
                    if (!(pipe.Location is LocationCurve lc) || lc.Curve == null) continue;

                    var lvl = pipe.ReferenceLevel ?? (targetDoc.GetElement(pipe.LevelId) as Level);
                    var sysTypeId = pipe.get_Parameter(BuiltInParameter.RBS_PIPING_SYSTEM_TYPE_PARAM)?.AsElementId();
                    var sysType = (sysTypeId != null && sysTypeId != ElementId.InvalidElementId) ? targetDoc.GetElement(sysTypeId) : null;
                    double diamFt = pipe.get_Parameter(BuiltInParameter.RBS_PIPE_DIAMETER_PARAM)?.AsDouble() ?? 0.0;
                    double slopeVal = pipe.get_Parameter(BuiltInParameter.RBS_PIPE_SLOPE)?.AsDouble() ?? 0.0;

                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["curve"] = BuildPulledLineCurve(lc.Curve, ctx, linkXf),
                        ["type_name"] = pipe.PipeType?.Name ?? string.Empty
                    };
                    if (!string.IsNullOrEmpty(sysType?.Name))
                        fields["system_type"] = sysType.Name;
                    if (diamFt > 1e-6)
                        fields["diameter_mm"] = Math.Round(UnitUtils.ConvertFromInternalUnits(diamFt, UnitTypeId.Millimeters), 2);
                    if (Math.Abs(slopeVal) > 1e-6)
                        fields["slope"] = Math.Round(slopeVal, 6);

                    try
                    {
                        var insIds = PipeInsulation.GetInsulationIds(targetDoc, pipe.Id);
                        if (insIds != null && insIds.Count > 0)
                        {
                            var ins = targetDoc.GetElement(insIds.First());
                            double insFt = ins?.get_Parameter(BuiltInParameter.RBS_INSULATION_THICKNESS)?.AsDouble() ?? 0.0;
                            if (insFt > 1e-6)
                                fields["insulation_mm"] = Math.Round(UnitUtils.ConvertFromInternalUnits(insFt, UnitTypeId.Millimeters), 2);
                        }
                    }
                    catch { }

                    var conns = ExtractMepConnectors(pipe, pipe.ConnectorManager, ctx, linkXf, elementSyncKeys, isLink, linkSlug);
                    if (conns.Count > 0)
                        fields["connectors"] = conns;

                    outElements.Add(Wrap(pipe, "pipe", track, fields));
                    pulledAnyMep = true;
                }
            }

            if (Want("Ducts"))
            {
                foreach (Element el in new FilteredElementCollector(targetDoc).OfCategory(BuiltInCategory.OST_DuctCurves).WhereElementIsNotElementType())
                {
                    if (!(el is Duct duct)) continue;
                    var track = ElementTracker.TryRead(duct);
                    if (trackedOnly && track == null) continue;
                    if (!(duct.Location is LocationCurve lc) || lc.Curve == null) continue;

                    var lvl = duct.ReferenceLevel ?? (targetDoc.GetElement(duct.LevelId) as Level);
                    var sysTypeId = duct.get_Parameter(BuiltInParameter.RBS_DUCT_SYSTEM_TYPE_PARAM)?.AsElementId();
                    var sysType = (sysTypeId != null && sysTypeId != ElementId.InvalidElementId) ? targetDoc.GetElement(sysTypeId) : null;
                    string shapeStr = MapConnectorShape(duct.DuctType?.Shape) ?? "rectangular";
                    double slopeVal = duct.get_Parameter(BuiltInParameter.RBS_DUCT_SLOPE)?.AsDouble() ?? 0.0;

                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["curve"] = BuildPulledLineCurve(lc.Curve, ctx, linkXf),
                        ["type_name"] = duct.DuctType?.Name ?? string.Empty,
                        ["shape"] = shapeStr
                    };
                    if (!string.IsNullOrEmpty(sysType?.Name))
                        fields["system_type"] = sysType.Name;

                    if (shapeStr == "round")
                    {
                        double diamFt = duct.get_Parameter(BuiltInParameter.RBS_CURVE_DIAMETER_PARAM)?.AsDouble() ?? 0.0;
                        if (diamFt > 1e-6)
                            fields["diameter_mm"] = Math.Round(UnitUtils.ConvertFromInternalUnits(diamFt, UnitTypeId.Millimeters), 2);
                    }
                    else
                    {
                        double widthFt = duct.get_Parameter(BuiltInParameter.RBS_CURVE_WIDTH_PARAM)?.AsDouble() ?? 0.0;
                        double heightFt = duct.get_Parameter(BuiltInParameter.RBS_CURVE_HEIGHT_PARAM)?.AsDouble() ?? 0.0;
                        if (widthFt > 1e-6)
                            fields["width_mm"] = Math.Round(UnitUtils.ConvertFromInternalUnits(widthFt, UnitTypeId.Millimeters), 2);
                        if (heightFt > 1e-6)
                            fields["height_mm"] = Math.Round(UnitUtils.ConvertFromInternalUnits(heightFt, UnitTypeId.Millimeters), 2);
                    }

                    if (Math.Abs(slopeVal) > 1e-6)
                        fields["slope"] = Math.Round(slopeVal, 6);

                    try
                    {
                        var insIds = DuctInsulation.GetInsulationIds(targetDoc, duct.Id);
                        if (insIds != null && insIds.Count > 0)
                        {
                            var ins = targetDoc.GetElement(insIds.First());
                            double insFt = ins?.get_Parameter(BuiltInParameter.RBS_INSULATION_THICKNESS)?.AsDouble() ?? 0.0;
                            if (insFt > 1e-6)
                                fields["insulation_mm"] = Math.Round(UnitUtils.ConvertFromInternalUnits(insFt, UnitTypeId.Millimeters), 2);
                        }
                    }
                    catch { }

                    var conns = ExtractMepConnectors(duct, duct.ConnectorManager, ctx, linkXf, elementSyncKeys, isLink, linkSlug);
                    if (conns.Count > 0)
                        fields["connectors"] = conns;

                    outElements.Add(Wrap(duct, "duct", track, fields));
                    pulledAnyMep = true;
                }
            }

            if (Want("CableTrays"))
            {
                foreach (Element el in new FilteredElementCollector(targetDoc).OfCategory(BuiltInCategory.OST_CableTray).WhereElementIsNotElementType())
                {
                    if (!(el is CableTray tray)) continue;
                    var track = ElementTracker.TryRead(tray);
                    if (trackedOnly && track == null) continue;
                    if (!(tray.Location is LocationCurve lc) || lc.Curve == null) continue;

                    var lvl = tray.ReferenceLevel ?? (targetDoc.GetElement(tray.LevelId) as Level);
                    var trayType = targetDoc.GetElement(tray.GetTypeId()) as CableTrayType;
                    double widthFt = tray.get_Parameter(BuiltInParameter.RBS_CABLETRAY_WIDTH_PARAM)?.AsDouble() ?? 0.0;
                    double heightFt = tray.get_Parameter(BuiltInParameter.RBS_CABLETRAY_HEIGHT_PARAM)?.AsDouble() ?? 0.0;
                    string svcType = tray.get_Parameter(BuiltInParameter.RBS_CTC_SERVICE_TYPE)?.AsString();

                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["curve"] = BuildPulledLineCurve(lc.Curve, ctx, linkXf),
                        ["type_name"] = trayType?.Name ?? string.Empty
                    };
                    if (!string.IsNullOrEmpty(svcType))
                    {
                        fields["service_type"] = svcType;
                        fields["system_type"] = svcType;
                    }
                    if (widthFt > 1e-6)
                        fields["width_mm"] = Math.Round(UnitUtils.ConvertFromInternalUnits(widthFt, UnitTypeId.Millimeters), 2);
                    if (heightFt > 1e-6)
                        fields["height_mm"] = Math.Round(UnitUtils.ConvertFromInternalUnits(heightFt, UnitTypeId.Millimeters), 2);

                    var conns = ExtractMepConnectors(tray, tray.ConnectorManager, ctx, linkXf, elementSyncKeys, isLink, linkSlug);
                    if (conns.Count > 0)
                        fields["connectors"] = conns;

                    outElements.Add(Wrap(tray, "cable_tray", track, fields));
                    pulledAnyMep = true;
                }
            }

            if (Want("Conduits"))
            {
                foreach (Element el in new FilteredElementCollector(targetDoc).OfCategory(BuiltInCategory.OST_Conduit).WhereElementIsNotElementType())
                {
                    if (!(el is Conduit conduit)) continue;
                    var track = ElementTracker.TryRead(conduit);
                    if (trackedOnly && track == null) continue;
                    if (!(conduit.Location is LocationCurve lc) || lc.Curve == null) continue;

                    var lvl = conduit.ReferenceLevel ?? (targetDoc.GetElement(conduit.LevelId) as Level);
                    var conduitType = targetDoc.GetElement(conduit.GetTypeId()) as ConduitType;
                    double diamFt = conduit.get_Parameter(BuiltInParameter.RBS_CONDUIT_DIAMETER_PARAM)?.AsDouble() ?? 0.0;
                    string svcType = conduit.get_Parameter(BuiltInParameter.RBS_CTC_SERVICE_TYPE)?.AsString();

                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["curve"] = BuildPulledLineCurve(lc.Curve, ctx, linkXf),
                        ["type_name"] = conduitType?.Name ?? string.Empty
                    };
                    if (!string.IsNullOrEmpty(svcType))
                        fields["system_type"] = svcType;
                    if (diamFt > 1e-6)
                        fields["diameter_mm"] = Math.Round(UnitUtils.ConvertFromInternalUnits(diamFt, UnitTypeId.Millimeters), 2);

                    var conns = ExtractMepConnectors(conduit, conduit.ConnectorManager, ctx, linkXf, elementSyncKeys, isLink, linkSlug);
                    if (conns.Count > 0)
                        fields["connectors"] = conns;

                    outElements.Add(Wrap(conduit, "conduit", track, fields));
                    pulledAnyMep = true;
                }
            }

            if (Want("MepEquipment"))
            {
                var mepEquipFilter = new ElementMulticategoryFilter(new[]
                {
                    BuiltInCategory.OST_MechanicalEquipment,
                    BuiltInCategory.OST_ElectricalEquipment,
                    BuiltInCategory.OST_PlumbingFixtures
                });
                foreach (FamilyInstance fi in new FilteredElementCollector(targetDoc).OfClass(typeof(FamilyInstance)).WherePasses(mepEquipFilter))
                {
                    var track = ElementTracker.TryRead(fi);
                    if (trackedOnly && track == null) continue;
                    if (!(fi.Location is LocationPoint lp)) continue;

                    try
                    {
                        var lvl = targetDoc.GetElement(fi.LevelId) as Level;
                        var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["level"] = lvl?.Name ?? string.Empty,
                            ["location"] = ctx.FromRevitXyz(XfPt(lp.Point)),
                            ["category"] = fi.Category != null ? ((BuiltInCategory)fi.Category.Id.Value).ToString() : "OST_MechanicalEquipment",
                            ["family_name"] = fi.Symbol?.FamilyName ?? string.Empty,
                            ["type_name"] = fi.Symbol?.Name ?? string.Empty
                        };

                        if (TryExtractFamilyInstanceRotationRad(fi, lp, out double mepRotRad, out _))
                            fields["rotation_deg"] = NormalizePullRotationDeg(mepRotRad, ctx, linkXf);
                        else
                            RecordPullRotationWarning(outDiagnostics, fi, "mep_equipment");

                        string sysName = fi.get_Parameter(BuiltInParameter.RBS_SYSTEM_NAME_PARAM)?.AsString();
                        if (!string.IsNullOrEmpty(sysName))
                            fields["system_type"] = sysName;

                        var conns = ExtractMepConnectors(fi, fi.MEPModel?.ConnectorManager, ctx, linkXf, elementSyncKeys, isLink, linkSlug);
                        if (conns.Count > 0)
                            fields["connectors"] = conns;

                        emittedMepEquipmentIds.Add(fi.Id.Value);
                        outElements.Add(Wrap(fi, "mep_equipment", track, fields));
                        pulledAnyMep = true;
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, fi, "mep_equipment", ex);
                    }
                }
            }

            if (Want("FamilyInstances"))
            {
                foreach (FamilyInstance fi in new FilteredElementCollector(targetDoc).OfClass(typeof(FamilyInstance)))
                {
                    if (emittedInsertElementIds.Contains(fi.Id.Value)) continue;
                    if (emittedMepEquipmentIds.Contains(fi.Id.Value)) continue;
                    // Mullions and panels come back with their curtain wall, not as loose instances.
                    if ((fi is Mullion || fi is Panel) && fi.Host is Wall) continue;

                    var track = ElementTracker.TryRead(fi);
                    // Only pull generic/component family instances that aren't already exported as Columns/Beams
                    if (trackedOnly && track == null) continue;
                    var catIdVal = fi.Category?.Id.Value ?? 0L;
                    if (catIdVal == (long)BuiltInCategory.OST_StructuralColumns ||
                        catIdVal == (long)BuiltInCategory.OST_Columns ||
                        catIdVal == (long)BuiltInCategory.OST_StructuralFraming)
                        continue;

                    if (!(fi.Location is LocationPoint lp)) continue;
                    try
                    {
                        var lvl = targetDoc.GetElement(fi.LevelId) as Level;
                        var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["level"] = lvl?.Name ?? string.Empty,
                            ["location"] = ctx.FromRevitXyz(XfPt(lp.Point)),
                            ["category"] = fi.Category != null ? ((BuiltInCategory)fi.Category.Id.Value).ToString() : string.Empty,
                            ["family_name"] = fi.Symbol?.FamilyName ?? string.Empty,
                            ["type_name"] = fi.Symbol?.Name ?? string.Empty
                        };

                        if (TryExtractFamilyInstanceRotationRad(fi, lp, out double fiRotRad, out _))
                            fields["rotation_deg"] = NormalizePullRotationDeg(fiRotRad, ctx, linkXf);
                        else
                            RecordPullRotationWarning(outDiagnostics, fi, "family_instance");

                        if (fi.Host != null)
                        {
                            var hostKey = ResolvePulledHostSyncKey(fi.Host, elementSyncKeys, isLink, linkSlug);
                            if (!string.IsNullOrEmpty(hostKey))
                                fields["host_sync_key"] = hostKey;
                        }

                        XYZ rawFacing = TryGetOrientationSafe(() => fi.FacingOrientation);
                        var facing = rawFacing != null ? ctx.FromRevitVector(XfVec(rawFacing)) : null;
                        if (facing != null) fields["facing"] = facing;
                        XYZ rawHand = TryGetOrientationSafe(() => fi.HandOrientation);
                        var hand = rawHand != null ? ctx.FromRevitVector(XfVec(rawHand)) : null;
                        if (hand != null) fields["hand"] = hand;
                        var cell = BimBuilder.ReadCellForPull(fi);
                        if (cell != null) fields["cell"] = cell;

                        outElements.Add(Wrap(fi, "family_instance", track, fields));
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, fi, "family_instance", ex);
                    }
                }
            }

            if (Want("Rooms"))
            {
                int unenclosedRooms = 0;
                foreach (SpatialElement se in new FilteredElementCollector(targetDoc).OfCategory(BuiltInCategory.OST_Rooms).WhereElementIsNotElementType())
                {
                    if (!(se is Room r)) continue;
                    var track = ElementTracker.TryRead(r);
                    if (trackedOnly && track == null) continue;
                    if (r.Location == null || (track == null && r.Area <= 0))
                    {
                        unenclosedRooms++;
                        continue;
                    }

                    var roomName = r.get_Parameter(BuiltInParameter.ROOM_NAME)?.AsString() ?? r.Name ?? string.Empty;
                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = roomName,
                        ["number"] = r.Number ?? string.Empty,
                        ["level"] = (targetDoc.GetElement(r.LevelId) as Level)?.Name ?? string.Empty,
                        ["area_m2"] = Math.Round(UnitUtils.ConvertFromInternalUnits(r.Area, UnitTypeId.SquareMeters), 3)
                    };
                    if (r.Volume > 1e-6)
                        fields["volume_m3"] = Math.Round(UnitUtils.ConvertFromInternalUnits(r.Volume, UnitTypeId.CubicMeters), 3);
                    if (r.UnboundedHeight > 1e-4)
                        fields["height"] = ctx.FromFeet(r.UnboundedHeight);
                    if (r.Location is LocationPoint rlp)
                        fields["location"] = ctx.FromRevitXyz(XfPt(rlp.Point));
                    ExtractSpatialBoundaries(r, ctx, linkXf, out var roomOuter, out var roomHoles);
                    if (roomOuter != null && roomOuter.Count >= 3)
                        fields["boundary"] = roomOuter;
                    if (roomHoles != null && roomHoles.Count > 0)
                        fields["openings"] = roomHoles;
                    outElements.Add(Wrap(r, "room", track, fields));
                }
                if (unenclosedRooms > 0 && outDiagnostics != null)
                {
                    outDiagnostics.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["filter"] = "bimmux-revit-daemon",
                        ["level"] = "warning",
                        ["code"] = "REVIT_ROOMS_UNENCLOSED",
                        ["message"] = $"Skipped {unenclosedRooms} unplaced, unenclosed, or redundant Revit room(s) with Area <= 0.",
                        ["metrics"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["unenclosed_rooms"] = unenclosedRooms }
                    });
                }
            }

            if (Want("Areas"))
            {
                foreach (SpatialElement se in new FilteredElementCollector(targetDoc).OfCategory(BuiltInCategory.OST_Areas).WhereElementIsNotElementType())
                {
                    if (!(se is Area a)) continue;
                    var track = ElementTracker.TryRead(a);
                    if (trackedOnly && track == null) continue;
                    if (a.Location == null || (track == null && a.Area <= 0)) continue;

                    var areaName = a.get_Parameter(BuiltInParameter.ROOM_NAME)?.AsString() ?? a.Name ?? string.Empty;
                    var schemeName = a.AreaScheme?.Name ?? string.Empty;
                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = areaName,
                        ["number"] = a.Number ?? string.Empty,
                        ["level"] = (targetDoc.GetElement(a.LevelId) as Level)?.Name ?? string.Empty,
                        ["area_m2"] = Math.Round(UnitUtils.ConvertFromInternalUnits(a.Area, UnitTypeId.SquareMeters), 3)
                    };
                    if (!string.IsNullOrEmpty(schemeName))
                        fields["area_scheme"] = schemeName;
                    if (a.Location is LocationPoint alp)
                        fields["location"] = ctx.FromRevitXyz(XfPt(alp.Point));
                    ExtractSpatialBoundaries(a, ctx, linkXf, out var areaOuter, out var areaHoles);
                    if (areaOuter != null && areaOuter.Count >= 3)
                        fields["boundary"] = areaOuter;
                    if (areaHoles != null && areaHoles.Count > 0)
                        fields["openings"] = areaHoles;
                    outElements.Add(Wrap(a, "area", track, fields));
                }
            }
        }

        private static List<object> ExtractWallInserts(Document doc, Wall wall, CoordContext ctx, Transform linkXf)
        {
            var list = new List<object>();
            IList<ElementId> ids;
            try { ids = wall.FindInserts(true, false, true, true); }
            catch { return list; }

            if (ids == null || ids.Count == 0) return list;

            foreach (var id in ids)
            {
                var ins = doc.GetElement(id);
                if (ins == null) continue;

                var rec = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["element_id"] = ins.Id.Value,
                    ["unique_id"] = ins.UniqueId ?? string.Empty,
                    ["category"] = ins.Category?.Name ?? string.Empty,
                    ["name"] = ins.Name ?? string.Empty
                };

                if (ins is FamilyInstance fi)
                {
                    rec["family_name"] = fi.Symbol?.FamilyName ?? string.Empty;
                    rec["type_name"] = fi.Symbol?.Name ?? string.Empty;
                }

                BoundingBoxXYZ bb = null;
                try { bb = ins.get_BoundingBox(null); } catch { }
                if (bb != null && bb.Min != null && bb.Max != null)
                {
                    XYZ bmin = bb.Min, bmax = bb.Max;
                    if (linkXf != null && !linkXf.IsIdentity)
                    {
                        var corners = new[]
                        {
                            linkXf.OfPoint(new XYZ(bmin.X, bmin.Y, bmin.Z)),
                            linkXf.OfPoint(new XYZ(bmax.X, bmin.Y, bmin.Z)),
                            linkXf.OfPoint(new XYZ(bmin.X, bmax.Y, bmin.Z)),
                            linkXf.OfPoint(new XYZ(bmax.X, bmax.Y, bmin.Z)),
                            linkXf.OfPoint(new XYZ(bmin.X, bmin.Y, bmax.Z)),
                            linkXf.OfPoint(new XYZ(bmax.X, bmin.Y, bmax.Z)),
                            linkXf.OfPoint(new XYZ(bmin.X, bmax.Y, bmax.Z)),
                            linkXf.OfPoint(new XYZ(bmax.X, bmax.Y, bmax.Z))
                        };
                        bmin = new XYZ(corners.Min(c => c.X), corners.Min(c => c.Y), corners.Min(c => c.Z));
                        bmax = new XYZ(corners.Max(c => c.X), corners.Max(c => c.Y), corners.Max(c => c.Z));
                    }

                    var center = (bmin + bmax) * 0.5;
                    rec["center"] = ctx.FromRevitXyz(center);
                    rec["bbox_min"] = ctx.FromRevitXyz(bmin);
                    rec["bbox_max"] = ctx.FromRevitXyz(bmax);

                    // ARC-70: Prefer explicit family width/height parameters; otherwise project onto host wall tangent
                    // instead of taking world XY bounding-box diagonal (which inflated width by wall thickness).
                    double widthFt = TryReadInsertDimensionFt(ins, isHeight: false);
                    double heightFt = TryReadInsertDimensionFt(ins, isHeight: true);
                    if (widthFt <= 1e-4)
                    {
                        XYZ wallDir = null;
                        if (wall.Location is LocationCurve wlc && wlc.Curve is Line wline)
                        {
                            var d = wline.Direction;
                            if (linkXf != null && !linkXf.IsIdentity) d = linkXf.OfVector(d);
                            double xyLen = Math.Sqrt(d.X * d.X + d.Y * d.Y);
                            if (xyLen > 1e-6) wallDir = new XYZ(d.X / xyLen, d.Y / xyLen, 0);
                        }
                        if (wallDir != null)
                        {
                            double dx = bmax.X - bmin.X;
                            double dy = bmax.Y - bmin.Y;
                            double ax = Math.Abs(wallDir.X);
                            double ay = Math.Abs(wallDir.Y);
                            // World AABB of W x T rotated by theta: dx = W*ax + T*ay, dy = W*ay + T*ax
                            // => dx*ax + dy*ay = W*(ax^2 + ay^2) + 2*T*ax*ay = W + 2*T*ax*ay
                            double projected = dx * ax + dy * ay - 2.0 * wall.Width * ax * ay;
                            widthFt = projected > 1e-3 ? projected : Math.Max(dx, dy);
                        }
                        else
                        {
                            widthFt = Math.Max(bmax.X - bmin.X, bmax.Y - bmin.Y);
                        }
                    }
                    if (heightFt <= 1e-4)
                        heightFt = bmax.Z - bmin.Z;

                    rec["width"] = ctx.FromFeet(widthFt);
                    rec["height"] = ctx.FromFeet(heightFt);
                }

                list.Add(rec);
            }

            return list;
        }

        private static double TryReadInsertDimensionFt(Element ins, bool isHeight)
        {
            var bips = isHeight
                ? new[] { BuiltInParameter.DOOR_HEIGHT, BuiltInParameter.WINDOW_HEIGHT, BuiltInParameter.FAMILY_HEIGHT_PARAM, BuiltInParameter.GENERIC_HEIGHT }
                : new[] { BuiltInParameter.DOOR_WIDTH, BuiltInParameter.WINDOW_WIDTH, BuiltInParameter.FAMILY_WIDTH_PARAM, BuiltInParameter.GENERIC_WIDTH };

            Element typeEl = (ins is FamilyInstance fi) ? fi.Symbol : null;
            foreach (var bip in bips)
            {
                var p = ins.get_Parameter(bip) ?? typeEl?.get_Parameter(bip);
                if (p != null && p.HasValue && p.StorageType == StorageType.Double)
                {
                    double v = p.AsDouble();
                    if (v > 1e-4) return v;
                }
            }
            return 0.0;
        }

        private static string SlugifyKey(string raw)
        {
            if (string.IsNullOrWhiteSpace(raw)) return "link";
            var chars = raw.Select(c => (char.IsLetterOrDigit(c) || c == '_' || c == '-') ? c : '_').ToArray();
            var s = new string(chars).Trim('_');
            return string.IsNullOrEmpty(s) ? "link" : s;
        }

        private static Dictionary<string, object> BuildPulledBase(
            Element el,
            string kind,
            TrackRecord track,
            Dictionary<string, object> fields,
            IList<string> extraParams = null,
            bool includeQuantities = false)
        {
            var obj = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = track?.SyncKey ?? $"revit/{kind}/{el.Id.Value}",
                ["kind"] = kind
            };

            foreach (var kv in fields)
                obj[kv.Key] = kv.Value;

            if (includeQuantities)
            {
                var qty = ExtractRevitSiQuantities(el);
                if (qty.Count > 0)
                    obj["quantities"] = qty;
            }

            bool isSpatialTep = kind == "room" || kind == "area";
            var parameters = ReadPulledElementParameters(el, extraParams, isSpatialTep, fields);
            if (parameters.Count > 0)
                obj["parameters"] = parameters;

            var revitMeta = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["unique_id"] = el.UniqueId ?? string.Empty,
                ["element_id"] = el.Id.Value,
                ["category"] = el.Category?.Name ?? string.Empty,
                ["tracked"] = track != null,
                ["source_id"] = track?.SourceId
            };

            if (el.Document != null)
            {
                if (el.Document.IsWorkshared && el.WorksetId != null && el.WorksetId != WorksetId.InvalidWorksetId)
                {
                    try
                    {
                        var ws = el.Document.GetWorksetTable().GetWorkset(el.WorksetId);
                        if (ws != null && ws.Kind == WorksetKind.UserWorkset && !string.IsNullOrEmpty(ws.Name))
                            revitMeta["workset"] = ws.Name;
                    }
                    catch { }
                }

                if (el.CreatedPhaseId != null && el.CreatedPhaseId != ElementId.InvalidElementId)
                {
                    var ph = el.Document.GetElement(el.CreatedPhaseId) as Phase;
                    if (ph != null && !string.IsNullOrEmpty(ph.Name))
                        revitMeta["phase"] = ph.Name;
                }
            }

            string ifcClass = el.get_Parameter(BuiltInParameter.IFC_EXPORT_ELEMENT_AS)?.AsString();
            string ifcPredef = el.get_Parameter(BuiltInParameter.IFC_EXPORT_PREDEFINEDTYPE)?.AsString();
            string ifcTypeClass = null;
            string ifcTypePredef = null;
            if (el.Document != null)
            {
                var typeId = el.GetTypeId();
                if (typeId != null && typeId != ElementId.InvalidElementId)
                {
                    var typeEl = el.Document.GetElement(typeId);
                    if (typeEl != null)
                    {
                        ifcTypeClass = typeEl.get_Parameter(BuiltInParameter.IFC_EXPORT_ELEMENT_TYPE_AS)?.AsString();
                        ifcTypePredef = typeEl.get_Parameter(BuiltInParameter.IFC_EXPORT_PREDEFINEDTYPE_TYPE)?.AsString();
                    }
                }
            }
            ApplyPulledIfcExtensions(obj, ifcClass, ifcTypeClass, ifcPredef, ifcTypePredef);

            obj["revit"] = revitMeta;
            return obj;
        }

        internal static Dictionary<string, object> ReadPulledElementParameters(
            Element el,
            IList<string> extraParams = null,
            bool isSpatialTep = false,
            Dictionary<string, object> fields = null)
        {
            var parameters = new Dictionary<string, object>(StringComparer.Ordinal);
            if (el == null)
                return parameters;

            var mark = el.get_Parameter(BuiltInParameter.ALL_MODEL_MARK)?.AsString();
            if (!string.IsNullOrEmpty(mark)) parameters["Mark"] = mark;
            var comments = el.get_Parameter(BuiltInParameter.ALL_MODEL_INSTANCE_COMMENTS)?.AsString();
            if (!string.IsNullOrEmpty(comments)) parameters["Comments"] = comments;

            if (isSpatialTep)
            {
                if (fields != null && fields.TryGetValue("area_scheme", out var schemeObj) && schemeObj is string schemeStr && !string.IsNullOrEmpty(schemeStr))
                    parameters["AreaScheme"] = schemeStr;
                var dept = el.get_Parameter(BuiltInParameter.ROOM_DEPARTMENT)?.AsString();
                if (!string.IsNullOrEmpty(dept)) parameters["Department"] = dept;
                var occ = el.get_Parameter(BuiltInParameter.ROOM_OCCUPANCY)?.AsString();
                if (!string.IsNullOrEmpty(occ)) parameters["Occupancy"] = occ;
                var areaType = el.get_Parameter(BuiltInParameter.AREA_TYPE)?.AsValueString();
                if (!string.IsNullOrEmpty(areaType)) parameters["AreaType"] = areaType;
            }

            bool hasExtra = extraParams != null && extraParams.Count > 0;

            // Include RUS_* / МССК parameters, all non-empty Shared/Project parameters on Rooms & Areas
            // (for apartment mix / TEP schedules), plus any explicitly requested extra_params
            foreach (Parameter p in el.Parameters)
            {
                var pName = p?.Definition?.Name;
                if (string.IsNullOrEmpty(pName)) continue;

                bool isAgr = pName.StartsWith("RUS_", StringComparison.OrdinalIgnoreCase) ||
                    pName.IndexOf("МССК", StringComparison.OrdinalIgnoreCase) >= 0;

                if (isAgr)
                {
                    var val = ReadPulledParameterValue(p);
                    if (val != null)
                        parameters[pName] = val;
                    continue;
                }

                if (isSpatialTep && !parameters.ContainsKey(pName) && p.HasValue)
                {
                    bool isCustomSharedOrProject = p.IsShared ||
                        (p.Definition is InternalDefinition idef && idef.BuiltInParameter == BuiltInParameter.INVALID);
                    if (isCustomSharedOrProject)
                    {
                        var val = ReadPulledParameterValue(p);
                        if (val != null)
                            parameters[pName] = val;
                        continue;
                    }
                }

                if (hasExtra && !parameters.ContainsKey(pName) && MatchesExtraParam(pName, extraParams))
                {
                    var val = ReadPulledParameterValue(p);
                    if (val != null)
                        parameters[pName] = val;
                }
            }

            return parameters;
        }

        private static bool MatchesExtraParam(string paramName, IList<string> extraParams)
        {
            for (int i = 0; i < extraParams.Count; i++)
            {
                var pattern = extraParams[i];
                if (string.IsNullOrEmpty(pattern)) continue;

                int starIdx = pattern.IndexOf('*');
                if (starIdx < 0)
                {
                    if (string.Equals(paramName, pattern, StringComparison.OrdinalIgnoreCase))
                        return true;
                }
                else if (pattern == "*")
                {
                    return true;
                }
                else if (pattern.StartsWith("*", StringComparison.Ordinal) && pattern.EndsWith("*", StringComparison.Ordinal) && pattern.Length > 2)
                {
                    var mid = pattern.Substring(1, pattern.Length - 2);
                    if (paramName.IndexOf(mid, StringComparison.OrdinalIgnoreCase) >= 0)
                        return true;
                }
                else if (pattern.EndsWith("*", StringComparison.Ordinal))
                {
                    var prefix = pattern.Substring(0, pattern.Length - 1);
                    if (paramName.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
                        return true;
                }
                else if (pattern.StartsWith("*", StringComparison.Ordinal))
                {
                    var suffix = pattern.Substring(1);
                    if (paramName.EndsWith(suffix, StringComparison.OrdinalIgnoreCase))
                        return true;
                }
                else
                {
                    var prefix = pattern.Substring(0, starIdx);
                    var suffix = pattern.Substring(starIdx + 1);
                    if (paramName.Length >= prefix.Length + suffix.Length &&
                        paramName.StartsWith(prefix, StringComparison.OrdinalIgnoreCase) &&
                        paramName.EndsWith(suffix, StringComparison.OrdinalIgnoreCase))
                        return true;
                }
            }
            return false;
        }

        private static Dictionary<string, object> ExtractRevitSiQuantities(Element el)
        {
            var q = new Dictionary<string, object>(StringComparer.Ordinal);
            if (el == null) return q;

            var pArea = el.get_Parameter(BuiltInParameter.HOST_AREA_COMPUTED);
            if (pArea != null && pArea.HasValue && pArea.StorageType == StorageType.Double)
            {
                double areaM2 = UnitUtils.ConvertFromInternalUnits(pArea.AsDouble(), UnitTypeId.SquareMeters);
                if (areaM2 > 1e-6) q["area_m2"] = Math.Round(areaM2, 4);
            }

            var pVol = el.get_Parameter(BuiltInParameter.HOST_VOLUME_COMPUTED);
            if (pVol != null && pVol.HasValue && pVol.StorageType == StorageType.Double)
            {
                double volM3 = UnitUtils.ConvertFromInternalUnits(pVol.AsDouble(), UnitTypeId.CubicMeters);
                if (volM3 > 1e-6) q["volume_m3"] = Math.Round(volM3, 4);
            }

            var pLen = el.get_Parameter(BuiltInParameter.CURVE_ELEM_LENGTH);
            if (pLen != null && pLen.HasValue && pLen.StorageType == StorageType.Double)
            {
                double lenM = UnitUtils.ConvertFromInternalUnits(pLen.AsDouble(), UnitTypeId.Meters);
                if (lenM > 1e-6) q["length_m"] = Math.Round(lenM, 4);
            }

            return q;
        }

        private static object ReadPulledParameterValue(Parameter p)
        {
            if (p == null || !p.HasValue) return null;

            switch (p.StorageType)
            {
                case StorageType.String:
                {
                    var s = p.AsString();
                    return string.IsNullOrEmpty(s) ? null : s;
                }
                case StorageType.Integer:
                {
                    try
                    {
                        if (p.Definition != null && p.Definition.GetDataType() == SpecTypeId.Boolean.YesNo)
                            return p.AsInteger() != 0;
                    }
                    catch { }
                    return p.AsInteger();
                }
                case StorageType.Double:
                {
                    double raw = p.AsDouble();
                    var kind = BimBuilder.ClassifyDoubleParameterKind(p);
                    return ParameterValueConverter.ConvertRevitInternalDoubleForPull(raw, kind);
                }
                case StorageType.ElementId:
                {
                    var vs = p.AsValueString();
                    if (!string.IsNullOrEmpty(vs)) return vs;
                    var eid = p.AsElementId();
                    return (eid != null && eid != ElementId.InvalidElementId) ? (object)eid.Value : null;
                }
                default:
                    return null;
            }
        }

        /// <summary>
        /// Pure-managed rotation resolution cascade for FamilyInstance extraction (ARC-106):
        /// 1) LocationPoint.Rotation (may throw InvalidOperationException in Revit for tilted/hosted/non-vertical instances)
        /// 2) GetTransform().BasisX projected onto XY plane
        /// 3) HandOrientation projected onto XY plane
        /// Never throws; returns false when no finite XY rotation can be extracted.
        /// </summary>
        internal static bool TryResolveRotationRadFromSources(
            Func<double> readLocationRotation,
            Func<(double X, double Y, double Z)?> readTransformBasisX,
            Func<(double X, double Y, double Z)?> readHandOrientation,
            out double rotationRad,
            out string source)
        {
            rotationRad = 0.0;
            source = "unavailable";

            if (readLocationRotation != null)
            {
                try
                {
                    double r = readLocationRotation();
                    if (!double.IsNaN(r) && !double.IsInfinity(r))
                    {
                        rotationRad = r;
                        source = "location_point";
                        return true;
                    }
                }
                catch { }
            }

            if (readTransformBasisX != null)
            {
                try
                {
                    var bx = readTransformBasisX();
                    if (bx.HasValue)
                    {
                        double xyLen = Math.Sqrt(bx.Value.X * bx.Value.X + bx.Value.Y * bx.Value.Y);
                        if (xyLen > 1e-6 && !double.IsNaN(xyLen) && !double.IsInfinity(xyLen))
                        {
                            rotationRad = Math.Atan2(bx.Value.Y, bx.Value.X);
                            source = "transform_basis_x";
                            return true;
                        }
                    }
                }
                catch { }
            }

            if (readHandOrientation != null)
            {
                try
                {
                    var ho = readHandOrientation();
                    if (ho.HasValue)
                    {
                        double xyLen = Math.Sqrt(ho.Value.X * ho.Value.X + ho.Value.Y * ho.Value.Y);
                        if (xyLen > 1e-6 && !double.IsNaN(xyLen) && !double.IsInfinity(xyLen))
                        {
                            rotationRad = Math.Atan2(ho.Value.Y, ho.Value.X);
                            source = "hand_orientation";
                            return true;
                        }
                    }
                }
                catch { }
            }

            return false;
        }

        internal static bool TryExtractFamilyInstanceRotationRad(
            FamilyInstance fi,
            LocationPoint lp,
            out double rotationRad,
            out string source)
        {
            return TryResolveRotationRadFromSources(
                readLocationRotation: () =>
                {
                    var activeLp = (fi?.Location as LocationPoint) ?? lp;
                    if (activeLp == null) throw new InvalidOperationException("No LocationPoint.");
                    return activeLp.Rotation;
                },
                readTransformBasisX: () =>
                {
                    var xf = fi?.GetTransform();
                    if (xf == null || xf.BasisX == null) return null;
                    return (xf.BasisX.X, xf.BasisX.Y, xf.BasisX.Z);
                },
                readHandOrientation: () =>
                {
                    var ho = fi?.HandOrientation;
                    if (ho == null) return null;
                    return (ho.X, ho.Y, ho.Z);
                },
                out rotationRad,
                out source);
        }

        private static XYZ TryGetOrientationSafe(Func<XYZ> getter)
        {
            try { return getter?.Invoke(); }
            catch { return null; }
        }

        private static void RecordPullRotationWarning(List<object> outDiagnostics, FamilyInstance fi, string scope)
        {
            long eid = fi?.Id?.Value ?? -1L;
            string fam = fi?.Symbol?.FamilyName ?? string.Empty;
            outDiagnostics.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["filter"] = "bimmux-revit-daemon",
                ["level"] = "warn",
                ["code"] = "PULL_ROTATION_UNAVAILABLE",
                ["message"] = $"Could not extract rotation for {scope} FamilyInstance element_id={eid} ('{fam}'); omitted rotation_deg.",
                ["metrics"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["element_id"] = eid,
                    ["scope"] = scope,
                    ["family_name"] = fam
                }
            });
        }

        private static void RecordPullElementSkippedWarning(List<object> outDiagnostics, Element el, string scope, Exception ex)
        {
            long eid = el?.Id?.Value ?? -1L;
            string name = el?.Name ?? string.Empty;
            outDiagnostics.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["filter"] = "bimmux-revit-daemon",
                ["level"] = "warn",
                ["code"] = "PULL_ELEMENT_SKIPPED",
                ["message"] = $"Skipped {scope} element_id={eid} ('{name}') during pull: {ex.Message}",
                ["metrics"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["element_id"] = eid,
                    ["scope"] = scope
                }
            });
        }

        private static double NormalizePullRotationDeg(double revitRotRad, CoordContext ctx, Transform linkXf)
        {
            double rad = revitRotRad;
            if (linkXf != null && !linkXf.IsIdentity)
                rad += Math.Atan2(linkXf.BasisX.Y, linkXf.BasisX.X);
            if (ctx != null && Math.Abs(ctx.RotationRad) > 1e-9)
                rad -= ctx.RotationRad;

            double deg = (rad * 180.0 / Math.PI) % 360.0;
            if (deg < 0.0) deg += 360.0;
            if (Math.Abs(deg - 360.0) < 1e-4) deg = 0.0;
            return Math.Round(deg, 4);
        }

        private static double? TryExtractRoofSlopeDeg(Document doc, FootPrintRoof roof, ElementId sketchId)
        {
            if (doc == null || roof == null || sketchId == null || sketchId == ElementId.InvalidElementId)
                return null;
            var sketch = doc.GetElement(sketchId) as Sketch;
            if (sketch == null) return null;

            foreach (var eid in sketch.GetAllElements())
            {
                if (doc.GetElement(eid) is ModelCurve mc)
                {
                    try
                    {
                        if (roof.get_DefinesSlope(mc))
                        {
                            double tanSlope = roof.get_SlopeAngle(mc);
                            if (tanSlope > 1e-6)
                                return Math.Round(Math.Atan(tanSlope) * 180.0 / Math.PI, 3);
                        }
                    }
                    catch { }
                }
            }
            return null;
        }

        private static List<(double X, double Y)> ExtractSketchOuterBoundaryVerticesFt(Sketch sketch, out bool allEdgesStraight)
        {
            allEdgesStraight = true;
            var verts = new List<(double X, double Y)>();
            if (sketch?.Profile == null || sketch.Profile.Size == 0)
                return verts;

            foreach (Curve c in sketch.Profile.get_Item(0))
            {
                if (c is Line)
                {
                    var p0 = c.GetEndPoint(0);
                    verts.Add((p0.X, p0.Y));
                }
                else
                {
                    allEdgesStraight = false;
                    var tess = c.Tessellate();
                    for (int i = 0; i < tess.Count - 1; i++)
                        verts.Add((tess[i].X, tess[i].Y));
                }
            }
            return verts;
        }

        private static bool TryExtractFloorSlopeArrow(
            Document doc,
            Floor floor,
            Sketch sketch,
            double floorBaseZFt,
            IReadOnlyList<(double X, double Y)> boundaryVertsFt,
            out (double X, double Y) arrowTailFt,
            out (double X, double Y) arrowHeadFt,
            out double tailZFt,
            out double signedSlopeTan)
        {
            arrowTailFt = (0.0, 0.0);
            arrowHeadFt = (0.0, 0.0);
            tailZFt = floorBaseZFt;
            signedSlopeTan = 0.0;
            if (doc == null || floor == null || sketch == null)
                return false;

            var sketchElemIds = sketch.GetAllElements();
            var floorSlopeP = floor.get_Parameter(BuiltInParameter.ROOF_SLOPE);
            double? floorSlopeVal = floorSlopeP != null && floorSlopeP.HasValue ? (double?)floorSlopeP.AsDouble() : null;

            // Pass 1: explicit slope arrow in the floor sketch (has SPECIFY_SLOPE_OR_OFFSET)
            foreach (var eid in sketchElemIds)
            {
                if (!(doc.GetElement(eid) is ModelCurve mc) || !(mc.GeometryCurve is Line arrowLine))
                    continue;
                var specParam = mc.get_Parameter(BuiltInParameter.SPECIFY_SLOPE_OR_OFFSET);
                if (specParam == null)
                    continue;

                var p0 = arrowLine.GetEndPoint(0);
                var p1 = arrowLine.GetEndPoint(1);
                double arrowLenXy = Math.Sqrt(Math.Pow(p1.X - p0.X, 2) + Math.Pow(p1.Y - p0.Y, 2));
                if (arrowLenXy < 1e-6)
                    continue;

                var tailLvlId = mc.get_Parameter(BuiltInParameter.SLOPE_ARROW_LEVEL_START)?.AsElementId();
                var headLvlId = mc.get_Parameter(BuiltInParameter.SLOPE_ARROW_LEVEL_END)?.AsElementId();
                double tailBaseZ = (tailLvlId != null && tailLvlId != ElementId.InvalidElementId && doc.GetElement(tailLvlId) is Level tl)
                    ? tl.ProjectElevation
                    : floorBaseZFt;
                double headBaseZ = (headLvlId != null && headLvlId != ElementId.InvalidElementId && doc.GetElement(headLvlId) is Level hl)
                    ? hl.ProjectElevation
                    : floorBaseZFt;
                double tailOff = mc.get_Parameter(BuiltInParameter.SLOPE_START_HEIGHT)?.AsDouble() ?? 0.0;
                double headOff = mc.get_Parameter(BuiltInParameter.SLOPE_END_HEIGHT)?.AsDouble() ?? 0.0;
                var arrowSlopeP = mc.get_Parameter(BuiltInParameter.ROOF_SLOPE);

                var (resolvedTailZ, resolvedSlope) = BimBuilder.ResolveSlopeArrowSlopeAndTailZ(
                    specParam.HasValue ? (int?)specParam.AsInteger() : null,
                    arrowSlopeP != null && arrowSlopeP.HasValue ? (double?)arrowSlopeP.AsDouble() : null,
                    floorSlopeVal,
                    tailBaseZ,
                    headBaseZ,
                    tailOff,
                    headOff,
                    arrowLenXy);

                if (Math.Abs(resolvedSlope) > 1e-9)
                {
                    arrowTailFt = (p0.X, p0.Y);
                    arrowHeadFt = (p1.X, p1.Y);
                    tailZFt = resolvedTailZ;
                    signedSlopeTan = resolvedSlope;
                    return true;
                }
            }

            // Pass 2: fallback for a slope-defining boundary edge (CURVE_IS_SLOPE_DEFINING)
            foreach (var eid in sketchElemIds)
            {
                if (!(doc.GetElement(eid) is ModelCurve mc) || !(mc.GeometryCurve is Line edgeLine))
                    continue;
                var defSlope = mc.get_Parameter(BuiltInParameter.CURVE_IS_SLOPE_DEFINING);
                if (defSlope == null || !defSlope.HasValue || defSlope.AsInteger() == 0)
                    continue;
                var slopeP = mc.get_Parameter(BuiltInParameter.ROOF_SLOPE) ?? floorSlopeP;
                if (slopeP == null || !slopeP.HasValue || Math.Abs(slopeP.AsDouble()) <= 1e-9)
                    continue;

                var e0 = edgeLine.GetEndPoint(0);
                var e1 = edgeLine.GetEndPoint(1);
                double ex = e1.X - e0.X;
                double ey = e1.Y - e0.Y;
                double elen = Math.Sqrt(ex * ex + ey * ey);
                if (elen < 1e-6)
                    continue;

                var mid = ((e0.X + e1.X) * 0.5, (e0.Y + e1.Y) * 0.5);
                double nx = -ey / elen;
                double ny = ex / elen;
                if (boundaryVertsFt != null && boundaryVertsFt.Count > 0)
                {
                    double cx = boundaryVertsFt.Average(v => v.X);
                    double cy = boundaryVertsFt.Average(v => v.Y);
                    if ((cx - mid.Item1) * nx + (cy - mid.Item2) * ny < 0.0)
                    {
                        nx = -nx;
                        ny = -ny;
                    }
                }

                arrowTailFt = mid;
                arrowHeadFt = (mid.Item1 + nx, mid.Item2 + ny);
                tailZFt = floorBaseZFt;
                signedSlopeTan = slopeP.AsDouble();
                return true;
            }

            return false;
        }

        private static void ExtractSpatialBoundaries(
            SpatialElement se,
            CoordContext ctx,
            Transform linkXf,
            out List<object> outerLoop,
            out List<object> holeLoops)
        {
            outerLoop = null;
            holeLoops = new List<object>();
            if (se == null) return;

            IList<IList<BoundarySegment>> loops;
            try
            {
                loops = se.GetBoundarySegments(new SpatialElementBoundaryOptions());
            }
            catch
            {
                return;
            }
            if (loops == null || loops.Count == 0) return;

            var scored = new List<(double area2, List<object> curves)>();
            foreach (var segList in loops)
            {
                if (segList == null || segList.Count < 3) continue;
                var irCurves = new List<object>(segList.Count);
                var pts = new List<XYZ>(segList.Count);
                foreach (var seg in segList)
                {
                    var c = seg?.GetCurve();
                    if (c == null) continue;
                    irCurves.Add(GeometryConverter.FromRevitCurve(c, ctx, linkXf));
                    pts.Add(c.GetEndPoint(0));
                }
                if (irCurves.Count < 3) continue;

                double a2 = 0.0;
                for (int i = 0; i < pts.Count; i++)
                {
                    var p0 = pts[i];
                    var p1 = pts[(i + 1) % pts.Count];
                    a2 += p0.X * p1.Y - p1.X * p0.Y;
                }
                scored.Add((Math.Abs(a2), irCurves));
            }

            if (scored.Count == 0) return;
            scored.Sort((x, y) => y.area2.CompareTo(x.area2));
            outerLoop = scored[0].curves;
            for (int i = 1; i < scored.Count; i++)
                holeLoops.Add(scored[i].curves);
        }

        private static List<object> ExtractOpeningBoundary(Opening op, CoordContext ctx, Transform linkXf)
        {
            var loop = new List<object>();
            if (op == null) return loop;

            if (!op.IsRectBoundary && op.BoundaryCurves != null && op.BoundaryCurves.Size > 0)
            {
                foreach (Curve c in op.BoundaryCurves)
                {
                    if (c != null)
                        loop.Add(GeometryConverter.FromRevitCurve(c, ctx, linkXf));
                }
                return loop;
            }

            if (op.IsRectBoundary && op.BoundaryRect != null && op.BoundaryRect.Count >= 2)
            {
                var p0 = op.BoundaryRect[0];
                var p1 = op.BoundaryRect[1];
                var c0 = new XYZ(p0.X, p0.Y, p0.Z);
                var c1 = new XYZ(p1.X, p1.Y, p0.Z);
                var c2 = new XYZ(p1.X, p1.Y, p1.Z);
                var c3 = new XYZ(p0.X, p0.Y, p1.Z);

                if (c0.DistanceTo(c1) > 1e-4 && c1.DistanceTo(c2) > 1e-4)
                {
                    loop.Add(GeometryConverter.FromRevitCurve(Line.CreateBound(c0, c1), ctx, linkXf));
                    loop.Add(GeometryConverter.FromRevitCurve(Line.CreateBound(c1, c2), ctx, linkXf));
                    loop.Add(GeometryConverter.FromRevitCurve(Line.CreateBound(c2, c3), ctx, linkXf));
                    loop.Add(GeometryConverter.FromRevitCurve(Line.CreateBound(c3, c0), ctx, linkXf));
                }
            }

            return loop;
        }

        private static string ResolvePulledHostSyncKey(
            Element host,
            Dictionary<long, string> elementSyncKeys,
            bool isLink,
            string linkSlug)
        {
            if (host == null) return null;
            if (elementSyncKeys.TryGetValue(host.Id.Value, out var known))
                return known;

            var hostTrack = ElementTracker.TryRead(host);
            if (hostTrack != null && !string.IsNullOrEmpty(hostTrack.SyncKey))
                return hostTrack.SyncKey;

            string hostKind;
            if (host is Wall) hostKind = "wall";
            else if (host is Floor) hostKind = "floor";
            else if (host is FootPrintRoof || host is RoofBase) hostKind = "roof";
            else if (host is Ceiling) hostKind = "ceiling";
            else if (host is Toposolid) hostKind = "toposolid";
            else if (host is Stairs) hostKind = "stair";
            else if (host is Pipe) hostKind = "pipe";
            else if (host is Duct) hostKind = "duct";
            else if (host is CableTray) hostKind = "cable_tray";
            else if (host is Conduit) hostKind = "conduit";
            else hostKind = "element";

            return isLink
                ? $"link/{linkSlug}/{hostKind}/{host.Id.Value}"
                : $"revit/{hostKind}/{host.Id.Value}";
        }

        private static Dictionary<string, object> BuildPulledLineCurve(Curve c, CoordContext ctx, Transform linkXf)
        {
            if (linkXf != null && !linkXf.IsIdentity)
                c = c.CreateTransformed(linkXf);
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "line",
                ["start"] = ctx.FromRevitXyz(c.GetEndPoint(0)),
                ["end"] = ctx.FromRevitXyz(c.GetEndPoint(1))
            };
        }

        private static string MapConnectorShape(ConnectorProfileType? profile)
        {
            if (!profile.HasValue) return null;
            switch (profile.Value)
            {
                case ConnectorProfileType.Round: return "round";
                case ConnectorProfileType.Rectangular: return "rectangular";
                case ConnectorProfileType.Oval: return "oval";
                default: return null;
            }
        }

        private static string MapConnectorDomain(Element owner, Domain domain)
        {
            if (owner is CableTray) return "cable_tray";
            if (owner is Conduit) return "conduit";
            switch (domain)
            {
                case Domain.DomainHvac: return "hvac";
                case Domain.DomainPiping: return "piping";
                case Domain.DomainElectrical: return "electrical";
                case Domain.DomainCableTrayConduit: return "cable_tray";
                default: return "other";
            }
        }

        private static List<object> ExtractMepConnectors(
            Element owner,
            ConnectorManager cm,
            CoordContext ctx,
            Transform linkXf,
            Dictionary<long, string> elementSyncKeys,
            bool isLink,
            string linkSlug)
        {
            var result = new List<object>();
            if (cm == null || cm.Connectors == null)
                return result;

            int idx = 0;
            foreach (Connector conn in cm.Connectors)
            {
                if (conn == null) continue;
                idx++;

                XYZ origin;
                try { origin = conn.Origin; }
                catch { continue; }

                if (linkXf != null && !linkXf.IsIdentity)
                    origin = linkXf.OfPoint(origin);

                var entry = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["id"] = $"c{idx}",
                    ["point"] = ctx.FromRevitXyz(origin),
                    ["domain"] = MapConnectorDomain(owner, conn.Domain)
                };

                try
                {
                    var basisZ = conn.CoordinateSystem?.BasisZ;
                    if (basisZ != null)
                    {
                        if (linkXf != null && !linkXf.IsIdentity)
                            basisZ = linkXf.OfVector(basisZ);
                        var dirList = ctx.FromRevitVector(basisZ);
                        if (dirList != null)
                            entry["direction"] = dirList;
                    }
                }
                catch { }

                try
                {
                    var shape = conn.Shape;
                    string shapeStr = MapConnectorShape(shape);
                    if (!string.IsNullOrEmpty(shapeStr))
                        entry["shape"] = shapeStr;

                    if (shape == ConnectorProfileType.Round)
                    {
                        double diamMm = Math.Round(UnitUtils.ConvertFromInternalUnits(conn.Radius * 2.0, UnitTypeId.Millimeters), 2);
                        if (diamMm > 0.0)
                            entry["diameter_mm"] = diamMm;
                    }
                    else if (shape == ConnectorProfileType.Rectangular || shape == ConnectorProfileType.Oval)
                    {
                        double wMm = Math.Round(UnitUtils.ConvertFromInternalUnits(conn.Width, UnitTypeId.Millimeters), 2);
                        double hMm = Math.Round(UnitUtils.ConvertFromInternalUnits(conn.Height, UnitTypeId.Millimeters), 2);
                        if (wMm > 0.0) entry["width_mm"] = wMm;
                        if (hMm > 0.0) entry["height_mm"] = hMm;
                    }
                }
                catch { }

                if (conn.Domain == Domain.DomainHvac || conn.Domain == Domain.DomainPiping)
                {
                    try
                    {
                        switch (conn.Direction)
                        {
                            case FlowDirectionType.In: entry["flow_direction"] = "in"; break;
                            case FlowDirectionType.Out: entry["flow_direction"] = "out"; break;
                            case FlowDirectionType.Bidirectional: entry["flow_direction"] = "bidirectional"; break;
                        }
                    }
                    catch { }
                }

                try
                {
                    if (conn.IsConnected && conn.AllRefs != null)
                    {
                        foreach (Connector peer in conn.AllRefs)
                        {
                            if (peer?.Owner == null || peer.Owner.Id == owner.Id) continue;
                            if (peer.ConnectorType == ConnectorType.Logical) continue;
                            var peerKey = ResolvePulledHostSyncKey(peer.Owner, elementSyncKeys, isLink, linkSlug);
                            if (!string.IsNullOrEmpty(peerKey))
                            {
                                entry["connected_to"] = peerKey;
                                break;
                            }
                        }
                    }
                }
                catch { }

                result.Add(entry);
            }

            return result;
        }

        private static (List<object> outer, List<object> openings) ExtractSketchLoops(Document doc, ElementId sketchId, CoordContext ctx, Transform linkXf = null)
        {
            var outer = new List<object>();
            var openings = new List<object>();
            var sketch = doc.GetElement(sketchId) as Sketch;
            if (sketch != null && sketch.Profile != null && sketch.Profile.Size > 0)
            {
                for (int i = 0; i < sketch.Profile.Size; i++)
                {
                    var loop = new List<object>();
                    foreach (Curve c in sketch.Profile.get_Item(i))
                        loop.Add(GeometryConverter.FromRevitCurve(c, ctx, linkXf));

                    if (i == 0) outer = loop;
                    else openings.Add(loop);
                }
            }
            return (outer, openings);
        }

        private static bool TryBuildPulledPropertyLine(
            DirectShape ds,
            Dictionary<string, object> mesh,
            CoordContext ctx,
            out Dictionary<string, object> fields)
        {
            fields = null;
            if (mesh == null)
                return false;
            var verts = ((List<object>)mesh["vertices"])
                .Select(v => ((IList<object>)v).Select(Convert.ToDouble).ToArray()).ToList();
            var faces = ((List<object>)mesh["faces"])
                .Select(f => ((IList<object>)f).Select(Convert.ToInt32).ToArray()).ToList();
            if (!BimBuilder.TryRebuildPropertyLine(verts, faces, ctx.FromFeet(0.5 / 304.8), out var ring, out double height))
                return false;

            double bottomFt = ds.get_BoundingBox(null)?.Min.Z ?? 0.0;
            fields = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["name"] = ds.Name ?? string.Empty,
                ["level"] = BimBuilder.PropertyLineLevel(ds, bottomFt)?.Name ?? string.Empty,
                ["boundary"] = ring.Select(p => (object)p.Cast<object>().ToList()).ToList(),
                ["height"] = Math.Round(height, 4)
            };
            return true;
        }

        private static Dictionary<string, object> ExtractElementMesh(Element el, CoordContext ctx, Transform linkXf = null)
        {
            var geom = el.get_Geometry(new Options { DetailLevel = ViewDetailLevel.Medium });
            if (geom == null) return null;

            var verts = new List<object>();
            var faces = new List<object>();

            void AppendMesh(Mesh m)
            {
                if (m == null || m.NumTriangles == 0) return;
                int baseIdx = verts.Count;
                for (int i = 0; i < m.Vertices.Count; i++)
                {
                    var v = m.Vertices[i];
                    if (linkXf != null && !linkXf.IsIdentity) v = linkXf.OfPoint(v);
                    verts.Add(ctx.FromRevitXyz(v));
                }
                for (int t = 0; t < m.NumTriangles; t++)
                {
                    var tri = m.get_Triangle(t);
                    faces.Add(new List<object>
                    {
                        baseIdx + (int)tri.get_Index(0),
                        baseIdx + (int)tri.get_Index(1),
                        baseIdx + (int)tri.get_Index(2)
                    });
                }
            }

            foreach (GeometryObject obj in geom)
            {
                if (obj is Mesh m)
                {
                    AppendMesh(m);
                }
                else if (obj is Solid solid && solid.Faces.Size > 0)
                {
                    foreach (Face f in solid.Faces)
                        AppendMesh(f.Triangulate());
                }
            }

            if (verts.Count < 3 || faces.Count == 0)
                return null;

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["vertices"] = verts,
                ["faces"] = faces
            };
        }

        private static List<Dictionary<string, object>> ExtractElements(Dictionary<string, object> ir)
        {
            var list = new List<Dictionary<string, object>>();
            if (ir != null && ir.TryGetValue("elements", out var elObj) && elObj is IList<object> rawList)
            {
                foreach (var item in rawList)
                {
                    if (item is Dictionary<string, object> dict)
                        list.Add(dict);
                }
            }
            return list;
        }

        private static bool IsElementAlive(Document doc, Element elem)
        {
            if (elem == null || !elem.IsValidObject)
                return false;
            try
            {
                return doc != null && doc.GetElement(elem.Id) != null;
            }
            catch
            {
                return false;
            }
        }

        /// <summary>
        /// Action <c>plan</c> reports for a tracked element, decided the same way as in <c>apply</c>, so
        /// <c>plan --no-annotations</c> shows no drift right after <c>apply --no-annotations</c>.
        /// </summary>
        internal static string PlanActionForTracked(
            string storedHashEncoded,
            Dictionary<string, object> el,
            ElementHashes currentHashes,
            bool applyAnnotations)
        {
            switch (ClassifyTrackedAction(
                hasLiveElement: true,
                storedHashEncoded: storedHashEncoded,
                currentHashes: currentHashes,
                applyAnnotations: applyAnnotations,
                hasWriteParams: ElementTracker.HasWriteParameters(el),
                colorsRequested: false))
            {
                case "noop": return "noop";
                case "updated_params_only": return "update_params";
                default: return "update";
            }
        }

        /// <summary>
        /// Pure-managed decision helper classifying how an IR element should be synced.
        /// Explicitly requires <paramref name="hasLiveElement"/> to be true before returning
        /// "noop" or "updated_params_only", preventing ghost no-ops when a host recreation
        /// cascade-deletes hosted elements earlier in the same apply batch.
        /// </summary>
        internal static string ClassifyTrackedAction(
            bool hasLiveElement,
            string storedHashEncoded,
            ElementHashes currentHashes,
            bool applyAnnotations,
            bool hasWriteParams,
            bool colorsRequested)
        {
            if (!hasLiveElement || string.IsNullOrWhiteSpace(storedHashEncoded) || currentHashes == null)
                return "upsert";

            var stored = ElementTracker.ParseStoredHash(storedHashEncoded);
            if (stored == null)
                return "upsert";

            bool isNoop;
            if (stored.IsV2)
            {
                isNoop = string.Equals(stored.GeometryHash, currentHashes.GeometryHash, StringComparison.OrdinalIgnoreCase)
                    && string.Equals(stored.MetaHash, currentHashes.MetaHash, StringComparison.OrdinalIgnoreCase)
                    && !colorsRequested;
            }
            else
            {
                isNoop = string.Equals(stored.FullHash, currentHashes.FullHash, StringComparison.OrdinalIgnoreCase)
                    && !(applyAnnotations && hasWriteParams)
                    && !colorsRequested;
            }

            if (isNoop)
                return "noop";

            bool isParamsOnly = (stored.IsV2 && string.Equals(stored.GeometryHash, currentHashes.GeometryHash, StringComparison.OrdinalIgnoreCase))
                || (!stored.IsV2 && string.Equals(stored.FullHash, currentHashes.FullHash, StringComparison.OrdinalIgnoreCase));

            return isParamsOnly ? "updated_params_only" : "upsert";
        }

        /// <summary>
        /// Prune removes elements that left the IR. Loaded families carry a track record too, but deleting a family takes
        /// every instance with it, including those just applied and those the user placed by hand, so families always stay.
        /// </summary>
        internal const double BasePointShiftTolMm = 0.5;
        internal const double BasePointAngleTolDeg = 0.01;
        internal const double ConstantLevelShiftTolMm = 1.0;

        /// <summary>
        /// ARC-146: Emits a structured warning when the document's Project Base Point is shifted or rotated
        /// away from the Revit internal origin, naming the input IR's <c>coord_system.origin</c>.
        /// Returns <c>null</c> at zero shift so normal workflows get no extra messages.
        /// </summary>
        internal static Dictionary<string, object> BuildBasePointShiftWarning(
            Dictionary<string, object> basePointInfo,
            string irOrigin)
        {
            if (basePointInfo == null)
                return null;

            double xMm = basePointInfo.TryGetValue("x_mm", out var xv) && xv != null ? Convert.ToDouble(xv) : 0.0;
            double yMm = basePointInfo.TryGetValue("y_mm", out var yv) && yv != null ? Convert.ToDouble(yv) : 0.0;
            double zMm = basePointInfo.TryGetValue("z_mm", out var zv) && zv != null ? Convert.ToDouble(zv) : 0.0;
            double angleDeg = basePointInfo.TryGetValue("angle_deg", out var av) && av != null ? Convert.ToDouble(av) : 0.0;

            bool shifted = Math.Abs(xMm) > BasePointShiftTolMm
                || Math.Abs(yMm) > BasePointShiftTolMm
                || Math.Abs(zMm) > BasePointShiftTolMm
                || Math.Abs(angleDeg) > BasePointAngleTolDeg;
            if (!shifted)
                return null;

            string origin = string.IsNullOrWhiteSpace(irOrigin) ? "project_base" : irOrigin.Trim().ToLowerInvariant();
            string hint = origin == "internal"
                ? "Input IR uses origin='internal' (Revit internal origin), where Z=0 differs from project elevation 0.000. Verify level heights or export with --origin project_base."
                : (origin == "project_base"
                    ? "Input IR uses origin='project_base'; coordinates are offset by the Project Base Point shift relative to Revit internal origin."
                    : $"Input IR uses origin='{origin}'; verify coordinates against the document Project Base Point.");

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "coord_system",
                ["severity"] = "warning",
                ["code"] = "PROJECT_BASE_POINT_SHIFTED",
                ["origin"] = origin,
                ["project_base_point"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["x_mm"] = Math.Round(xMm, 2),
                    ["y_mm"] = Math.Round(yMm, 2),
                    ["z_mm"] = Math.Round(zMm, 2),
                    ["angle_deg"] = Math.Round(angleDeg, 4)
                },
                ["message"] = $"Project Base Point is shifted (X={xMm:F1} mm, Y={yMm:F1} mm, Z={zMm:F1} mm, rotation={angleDeg:F2} deg); input IR uses origin='{origin}'.",
                ["hint"] = hint
            };
        }

        /// <summary>
        /// ARC-146: Detects when IR level elevations differ from same-named Revit levels by a constant non-zero shift
        /// (typical sign of an internal vs project_base origin mismatch). Returns <c>null</c> when shift is zero
        /// or deltas are not constant.
        /// </summary>
        internal static Dictionary<string, object> DetectConstantLevelElevationShiftWarning(
            IReadOnlyList<(string Name, double TargetInternalZMm)> irLevels,
            IReadOnlyDictionary<string, double> revitLevelsInternalZMm,
            string irOrigin,
            double pbpZMm = 0.0)
        {
            if (irLevels == null || irLevels.Count == 0 || revitLevelsInternalZMm == null || revitLevelsInternalZMm.Count == 0)
                return null;

            var matched = new List<(string Name, double DeltaMm)>();
            var seenNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var (name, targetZMm) in irLevels)
            {
                if (string.IsNullOrWhiteSpace(name) || !seenNames.Add(name))
                    continue;
                if (revitLevelsInternalZMm.TryGetValue(name, out double revitZMm))
                {
                    matched.Add((name, targetZMm - revitZMm));
                }
            }

            if (matched.Count == 0)
                return null;

            double minD = matched.Min(m => m.DeltaMm);
            double maxD = matched.Max(m => m.DeltaMm);
            double avgD = matched.Average(m => m.DeltaMm);

            if (Math.Abs(avgD) <= ConstantLevelShiftTolMm)
                return null;

            if (matched.Count == 1)
            {
                // For a single matching level, warn only if its shift matches a non-zero Project Base Point Z shift.
                if (Math.Abs(pbpZMm) <= BasePointShiftTolMm ||
                    Math.Abs(Math.Abs(avgD) - Math.Abs(pbpZMm)) > ConstantLevelShiftTolMm)
                {
                    return null;
                }
            }
            else if ((maxD - minD) > ConstantLevelShiftTolMm)
            {
                return null;
            }

            string origin = string.IsNullOrWhiteSpace(irOrigin) ? "project_base" : irOrigin.Trim().ToLowerInvariant();
            double shiftRounded = Math.Round(avgD, 1);
            var levelNames = matched.Select(m => m.Name).ToList();

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "coord_system",
                ["severity"] = "warning",
                ["code"] = "LEVEL_ELEVATION_CONSTANT_SHIFT",
                ["origin"] = origin,
                ["shift_mm"] = shiftRounded,
                ["matched_levels"] = levelNames.Cast<object>().ToList(),
                ["message"] = $"IR levels (origin='{origin}') differ from same-named Revit levels by a constant {shiftRounded:+0.0;-0.0;0.0} mm across {levelNames.Count} level(s) ({string.Join(", ", levelNames)}).",
                ["hint"] = "Verify coord_system.origin (internal vs project_base) and Project Base Point Z before running apply."
            };
        }

        internal static bool MatchesSyncKeyGlob(string value, string pattern)
        {
            if (string.IsNullOrEmpty(pattern))
                return false;
            value ??= string.Empty;
            string v = value.ToLowerInvariant();
            string p = pattern.Trim().ToLowerInvariant();
            int vi = 0, pi = 0, starIdx = -1, matchIdx = 0;
            while (vi < v.Length)
            {
                if (pi < p.Length && (p[pi] == '?' || p[pi] == v[vi]))
                {
                    vi++;
                    pi++;
                }
                else if (pi < p.Length && p[pi] == '*')
                {
                    starIdx = pi;
                    matchIdx = vi;
                    pi++;
                }
                else if (starIdx != -1)
                {
                    pi = starIdx + 1;
                    matchIdx++;
                    vi = matchIdx;
                }
                else
                {
                    return false;
                }
            }
            while (pi < p.Length && p[pi] == '*')
                pi++;
            return pi == p.Length;
        }

        internal static bool MatchesAnySyncKeyGlob(string value, IList<string> patterns)
        {
            if (patterns == null || patterns.Count == 0)
                return true;
            foreach (var pat in patterns)
            {
                if (MatchesSyncKeyGlob(value, pat))
                    return true;
            }
            return false;
        }

        private static void ValidateOnlyPatternsAgainstTracked(
            IList<string> unmatchedIrOnlyPatterns,
            Dictionary<string, TrackRecord> tracked,
            string sourceId)
        {
            if (unmatchedIrOnlyPatterns == null || unmatchedIrOnlyPatterns.Count == 0)
                return;
            var stillUnmatched = new List<string>();
            foreach (var pat in unmatchedIrOnlyPatterns)
            {
                bool matchedTracked = !string.IsNullOrEmpty(sourceId) && tracked.Any(kv =>
                    string.Equals(kv.Value.SourceId, sourceId, StringComparison.Ordinal) &&
                    !kv.Key.StartsWith(BimBuilder.FamilyTrackKeyPrefix, StringComparison.Ordinal) &&
                    MatchesSyncKeyGlob(kv.Key, pat));
                if (!matchedTracked)
                    stillUnmatched.Add(pat);
            }
            if (stillUnmatched.Count > 0)
            {
                throw new BimmuxException(
                    "ONLY_NO_MATCHES",
                    $"--only pattern(s) matched no elements in the IR or tracked in Revit: {string.Join(", ", stillUnmatched)}.",
                    hint: "Check sync_key spelling or wildcard mask (e.g. --only \"wall/*\").",
                    retryable: false,
                    context: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["unmatched_patterns"] = stillUnmatched.Cast<object>().ToList()
                    });
            }
        }

        internal static bool IsPrunable(
            string trackedKey,
            string trackedSourceId,
            string sourceId,
            ICollection<string> seenKeys,
            IList<string> onlyPatterns = null,
            long trackedElementId = -1,
            ICollection<long> protectedElementIds = null)
        {
            if (!string.Equals(trackedSourceId, sourceId, StringComparison.Ordinal))
                return false;
            if (seenKeys.Contains(trackedKey))
                return false;
            if (protectedElementIds != null && trackedElementId > 0 && protectedElementIds.Contains(trackedElementId))
                return false;
            if (trackedKey.StartsWith(BimBuilder.FamilyTrackKeyPrefix, StringComparison.Ordinal))
                return false;
            if (onlyPatterns != null && onlyPatterns.Count > 0 && !MatchesAnySyncKeyGlob(trackedKey, onlyPatterns))
                return false;
            return true;
        }

        /// <summary>
        /// Orders IR elements by <see cref="KindOrder"/> AND explicit dependency references
        /// (<c>host_sync_key</c>, <c>parent_sync_key</c>, <c>depends_on</c>) using a stable
        /// topological sort. Cycles fall back deterministically to <see cref="KindOrder"/> + input index.
        /// </summary>
        internal static List<Dictionary<string, object>> SortElementsTopologically(List<Dictionary<string, object>> elements)
        {
            if (elements == null || elements.Count <= 1)
                return elements != null ? new List<Dictionary<string, object>>(elements) : new List<Dictionary<string, object>>();

            int n = elements.Count;
            var orders = new int[n];
            var keyToIndex = new Dictionary<string, int>(StringComparer.Ordinal);

            for (int i = 0; i < n; i++)
            {
                var el = elements[i];
                var kind = JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty;
                orders[i] = KindOrder.TryGetValue(kind, out var o) ? o : 90;

                var sk = JsonCodec.GetString(el, "sync_key", string.Empty);
                if (!string.IsNullOrEmpty(sk) && !keyToIndex.ContainsKey(sk))
                    keyToIndex[sk] = i;
            }

            var adj = new List<int>[n];
            var inDegree = new int[n];
            for (int i = 0; i < n; i++)
                adj[i] = new List<int>();

            void AddDep(int nodeIdx, string depKey)
            {
                if (string.IsNullOrWhiteSpace(depKey))
                    return;
                if (keyToIndex.TryGetValue(depKey.Trim(), out int depIdx) && depIdx != nodeIdx)
                {
                    if (!adj[depIdx].Contains(nodeIdx))
                    {
                        adj[depIdx].Add(nodeIdx);
                        inDegree[nodeIdx]++;
                    }
                }
            }

            for (int i = 0; i < n; i++)
            {
                var el = elements[i];
                AddDep(i, JsonCodec.GetString(el, "host_sync_key"));
                AddDep(i, JsonCodec.GetString(el, "parent_sync_key"));
                if (el != null && el.TryGetValue("depends_on", out var depsObj) && depsObj is IList<object> depsList)
                {
                    foreach (var d in depsList)
                        AddDep(i, Convert.ToString(d));
                }
            }

            // Stable priority queue using (KindOrder, originalIndex)
            var ready = new SortedSet<(int Order, int Index)>();
            for (int i = 0; i < n; i++)
            {
                if (inDegree[i] == 0)
                    ready.Add((orders[i], i));
            }

            var result = new List<Dictionary<string, object>>(n);
            var emitted = new bool[n];

            while (ready.Count > 0)
            {
                var next = ready.Min;
                ready.Remove(next);
                int idx = next.Index;
                emitted[idx] = true;
                result.Add(elements[idx]);

                foreach (int dependent in adj[idx])
                {
                    inDegree[dependent]--;
                    if (inDegree[dependent] == 0)
                        ready.Add((orders[dependent], dependent));
                }
            }

            // Append any remaining cyclic nodes deterministically by (KindOrder, Index)
            if (result.Count < n)
            {
                var remaining = Enumerable.Range(0, n)
                    .Where(i => !emitted[i])
                    .OrderBy(i => orders[i])
                    .ThenBy(i => i);
                foreach (int idx in remaining)
                    result.Add(elements[idx]);
            }

            return result;
        }

        internal static Dictionary<string, object> BuildMonitoredElementWarning(
            string syncKey,
            string kind,
            long elementId,
            string elementName,
            IList<long> monitoredLinkIds)
        {
            var w = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "copy_monitor_check",
                ["severity"] = "warning",
                ["code"] = "MONITORED_LINK_ELEMENT",
                ["sync_key"] = syncKey ?? string.Empty,
                ["kind"] = kind ?? string.Empty,
                ["element_id"] = elementId,
                ["message"] = $"{kind} '{elementName}' (id={elementId}) is Copy/Monitored from a linked model (IsMonitoringLinkElement=true); modifying it may trigger Revit Copy/Monitor alerts or transaction rollback."
            };
            if (monitoredLinkIds != null && monitoredLinkIds.Count > 0)
                w["monitored_link_ids"] = monitoredLinkIds.Cast<object>().ToList();
            return w;
        }

        private static void WarnOnMonitoredLevelsAndGrids(
            Document doc,
            List<Dictionary<string, object>> elements,
            Dictionary<string, TrackRecord> tracked,
            List<Dictionary<string, object>> warnings)
        {
            if (doc == null || elements == null || warnings == null)
                return;

            Dictionary<string, Level> levelsByName = null;
            Dictionary<string, Grid> gridsByName = null;

            foreach (var el in elements)
            {
                string kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).ToLowerInvariant();
                if (kind != "level" && kind != "grid")
                    continue;

                string syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
                string name = JsonCodec.GetString(el, "name");
                Element target = null;

                if (tracked != null && tracked.TryGetValue(syncKey, out var tr) && tr?.Element != null && tr.Element.IsValidObject)
                {
                    target = tr.Element;
                }
                else if (!string.IsNullOrEmpty(name))
                {
                    if (kind == "level")
                    {
                        if (levelsByName == null)
                        {
                            levelsByName = new Dictionary<string, Level>(StringComparer.OrdinalIgnoreCase);
                            foreach (Level l in new FilteredElementCollector(doc).OfClass(typeof(Level)))
                                if (!string.IsNullOrEmpty(l.Name) && !levelsByName.ContainsKey(l.Name))
                                    levelsByName[l.Name] = l;
                        }
                        if (levelsByName.TryGetValue(name, out var lvl))
                            target = lvl;
                    }
                    else
                    {
                        if (gridsByName == null)
                        {
                            gridsByName = new Dictionary<string, Grid>(StringComparer.OrdinalIgnoreCase);
                            foreach (Grid g in new FilteredElementCollector(doc).OfClass(typeof(Grid)))
                                if (!string.IsNullOrEmpty(g.Name) && !gridsByName.ContainsKey(g.Name))
                                    gridsByName[g.Name] = g;
                        }
                        if (gridsByName.TryGetValue(name, out var grd))
                            target = grd;
                    }
                }

                if (target == null)
                    continue;

                try
                {
                    if (target.IsMonitoringLinkElement())
                    {
                        var linkIds = new List<long>();
                        try
                        {
                            foreach (var lid in target.GetMonitoredLinkElementIds())
                                linkIds.Add(lid.Value);
                        }
                        catch { }
                        warnings.Add(BuildMonitoredElementWarning(syncKey, kind, target.Id.Value, target.Name ?? name, linkIds));
                    }
                }
                catch { }
            }
        }

        internal static void ApplyPulledIfcExtensions(
            Dictionary<string, object> obj,
            string ifcClass,
            string ifcTypeClass,
            string ifcPredefinedType,
            string ifcTypePredefinedType)
        {
            if (obj == null)
                return;

            string c = string.IsNullOrWhiteSpace(ifcClass) ? null : ifcClass.Trim();
            string tc = string.IsNullOrWhiteSpace(ifcTypeClass) ? null : ifcTypeClass.Trim();
            string pt = string.IsNullOrWhiteSpace(ifcPredefinedType) ? null : ifcPredefinedType.Trim();
            string tpt = string.IsNullOrWhiteSpace(ifcTypePredefinedType) ? null : ifcTypePredefinedType.Trim();

            if (c == null && tc == null && pt == null && tpt == null)
                return;

            if (!obj.TryGetValue("extensions", out var extObj) || !(extObj is Dictionary<string, object> extMap))
            {
                extMap = new Dictionary<string, object>(StringComparer.Ordinal);
                obj["extensions"] = extMap;
            }
            if (!extMap.TryGetValue("ifc", out var ifcObj) || !(ifcObj is Dictionary<string, object> ifcMap))
            {
                ifcMap = new Dictionary<string, object>(StringComparer.Ordinal);
                extMap["ifc"] = ifcMap;
            }

            if (c != null) ifcMap["class"] = c;
            if (tc != null) ifcMap["type_class"] = tc;
            if (pt != null) ifcMap["predefined_type"] = pt;
            if (tpt != null) ifcMap["type_predefined_type"] = tpt;
        }

        internal static void ApplyPulledColumnTopFields(
            Dictionary<string, object> fields,
            string topLevelName,
            double? topOffsetDocUnits)
        {
            if (fields == null)
                return;
            if (!string.IsNullOrEmpty(topLevelName))
            {
                fields["top_level"] = topLevelName;
                if (topOffsetDocUnits.HasValue)
                    fields["top_offset"] = topOffsetDocUnits.Value;
            }
            else if (topOffsetDocUnits.HasValue && Math.Abs(topOffsetDocUnits.Value) > 1e-6)
            {
                fields["top_offset"] = topOffsetDocUnits.Value;
            }
        }
    }
}
