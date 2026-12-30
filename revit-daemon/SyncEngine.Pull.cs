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
                    else if (string.Equals(s, "OST_RoomSeparationLines", StringComparison.OrdinalIgnoreCase) ||
                             string.Equals(s, "RoomSeparators", StringComparison.OrdinalIgnoreCase) ||
                             string.Equals(s, "RoomSeparator", StringComparison.OrdinalIgnoreCase))
                    {
                        cats.Add("RoomSeparators");
                    }
                    else if (string.Equals(s, "Rooms", StringComparison.OrdinalIgnoreCase) ||
                             string.Equals(s, "OST_Rooms", StringComparison.OrdinalIgnoreCase))
                    {
                        cats.Add("Rooms");
                        cats.Add("RoomSeparators");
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
                    "Openings", "DirectShapes", "FamilyInstances", "RoomSeparators", "Rooms", "Areas",
                    "Pipes", "Ducts", "CableTrays", "Conduits"
                });
            }

            return cats;
        }

        public static Dictionary<string, object> Pull(
            Document doc,
            Dictionary<string, object> paramObj,
            bool? includeDrawingsOverride = null)
        {
            var units = (JsonCodec.GetString(paramObj, "units", "mm") ?? "mm").Trim().ToLowerInvariant();
            var origin = (JsonCodec.GetString(paramObj, "origin", "project_base") ?? "project_base").Trim().ToLowerInvariant();
            bool trackedOnly = JsonCodec.GetBool(paramObj, "tracked_only", false);
            bool includeInserts = JsonCodec.GetBool(paramObj, "include_inserts", false);
            bool insertsAsInstances = JsonCodec.GetBool(paramObj, "inserts_as_instances", false);
            bool includeLinks = JsonCodec.GetBool(paramObj, "include_links", false);
            bool includeQuantities = JsonCodec.GetBool(paramObj, "include_quantities", false);
            bool includeDrawings = includeDrawingsOverride ?? JsonCodec.GetBool(paramObj, "include_drawings", false);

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
            var outMaterials = new List<object>();
            var seenMaterialNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var pulledHostElementSyncKeys = new Dictionary<long, string>();
            bool pulledAnyMep = false;

            PullFromDocument(doc, ctx, null, null, cats, trackedOnly, includeInserts, insertsAsInstances, includeQuantities, extraParams, outElements, outDiagnostics, outSystemTypes, seenSystemTypeNames, ref pulledAnyMep, pulledHostElementSyncKeys, outMaterials, seenMaterialNames);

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
                    PullFromDocument(linkDoc, ctx, xf, linkMeta, cats, trackedOnly: false, includeInserts: includeInserts, insertsAsInstances: insertsAsInstances, includeQuantities: includeQuantities, extraParams: extraParams, outElements: outElements, outDiagnostics: outDiagnostics, outSystemTypes: outSystemTypes, seenSystemTypeNames: seenSystemTypeNames, ref pulledAnyMep, outMaterials: outMaterials, seenMaterialNames: seenMaterialNames);
                    linksIncluded++;
                }
            }

            List<object> outDrawingViews = null;
            List<object> outDrawingItems = null;
            List<object> outAnnotationTypes = null;
            bool drawingsComplete = false;
            if (includeDrawings)
            {
                PullDrawingsFromDocument(
                    doc,
                    ctx,
                    trackedOnly,
                    hasCategoryFilter: rawCats.Count > 0,
                    out outDrawingViews,
                    out outDrawingItems,
                    out outAnnotationTypes,
                    out drawingsComplete,
                    outDiagnostics,
                    pulledHostElementSyncKeys);
            }

            var resultDoc = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["schema_version"] = includeDrawings ? "0.4" : ((outSystemTypes.Count > 0 || outMaterials.Count > 0) ? "0.3" : (pulledAnyMep ? "0.2" : "0.1")),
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
                    ["include_drawings"] = includeDrawings,
                    ["links_included"] = linksIncluded
                },
                ["elements"] = outElements
            };
            if (outMaterials.Count > 0)
                resultDoc["materials"] = outMaterials;
            if (outSystemTypes.Count > 0)
                resultDoc["system_types"] = outSystemTypes;
            if (includeDrawings && outAnnotationTypes != null && outAnnotationTypes.Count > 0)
                resultDoc["annotation_types"] = outAnnotationTypes;
            if (includeDrawings)
            {
                resultDoc["drawings"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["complete"] = drawingsComplete,
                    ["views"] = outDrawingViews ?? new List<object>(),
                    ["items"] = outDrawingItems ?? new List<object>()
                };
            }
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

        private static bool TryGetPulledInstanceLocation(FamilyInstance fi, out XYZ pt, out LocationPoint lp)
        {
            pt = null;
            lp = null;
            if (fi == null)
                return false;
            if (fi.Location is LocationPoint locPt && locPt.Point != null)
            {
                pt = locPt.Point;
                lp = locPt;
                return true;
            }
            // Doors and windows hosted in curtain wall cells often have a bare Location instead of LocationPoint.
            if (BimBuilder.IsCurtainInsert(fi) && fi.Host is Wall hw && hw.CurtainGrid != null)
            {
                try
                {
                    var xf = fi.GetTransform();
                    if (xf?.Origin != null)
                    {
                        pt = xf.Origin;
                        return true;
                    }
                }
                catch { }
                try
                {
                    var bb = fi.get_BoundingBox(null);
                    if (bb != null && bb.Min != null && bb.Max != null)
                    {
                        pt = (bb.Min + bb.Max) * 0.5;
                        return true;
                    }
                }
                catch { }
            }
            return false;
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
            ref bool pulledAnyMep,
            Dictionary<long, string> outElementSyncKeys = null,
            List<object> outMaterials = null,
            HashSet<string> seenMaterialNames = null)
        {
            bool Want(string name) => cats.Contains("all") || cats.Contains(name);
            bool isLink = linkMeta != null;
            string linkSlug = isLink ? SlugifyKey(Convert.ToString(linkMeta["link_name"])) : null;

            XYZ XfPt(XYZ pt) => (linkXf != null && !linkXf.IsIdentity) ? linkXf.OfPoint(pt) : pt;
            XYZ XfVec(XYZ v) => (v != null && linkXf != null && !linkXf.IsIdentity) ? linkXf.OfVector(v) : v;

            var elementSyncKeys = outElementSyncKeys ?? new Dictionary<long, string>();
            var emittedInsertElementIds = new HashSet<long>();
            var pulledMullionProfileCache = new Dictionary<long, MullionProfileSpec>();
            var emittedMepEquipmentIds = new HashSet<long>();
            var emittedRampIds = new HashSet<long>();
            var floorPlansByLevel = DrawingQa.BuildFloorPlanLookup(targetDoc, out var fallbackFloorPlan);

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
                    double? wallWidthFt = (!double.IsNaN(w.Width) && !double.IsInfinity(w.Width) && w.Width > 1e-6)
                        ? (double?)w.Width
                        : null;
                    double? wallThicknessMm = ResolvePulledThicknessMm(
                        TryGetCompoundStructureWidthFt(w.WallType),
                        new[] { wallWidthFt });
                    double thicknessMm = wallThicknessMm ?? Math.Round(UnitUtils.ConvertFromInternalUnits(w.Width, UnitTypeId.Millimeters), 2);
                    if (w.WallType != null && w.WallType.Kind == WallKind.Curtain)
                    {
                        BimBuilder.RegisterPulledCurtainSystemTypesAndMaterials(
                            targetDoc, w, outSystemTypes, seenSystemTypeNames, outMaterials, seenMaterialNames, pulledMullionProfileCache);
                    }
                    else if (w.WallType != null && wallThicknessMm.HasValue)
                    {
                        TryRegisterPulledSystemType("wall", w.WallType.Name, wallThicknessMm, outSystemTypes, seenSystemTypeNames);
                    }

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
                    RoomBoundingHelper.ApplyPulledRoomBoundingField(fields, RoomBoundingHelper.TryReadFromElement(w));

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
                        var candidateInsIds = new List<ElementId>();
                        try
                        {
                            var found = w.FindInserts(true, false, true, true);
                            if (found != null) candidateInsIds.AddRange(found);
                        }
                        catch { }
                        if (w.CurtainGrid != null)
                        {
                            try
                            {
                                var panelIds = w.CurtainGrid.GetPanelIds();
                                if (panelIds != null)
                                {
                                    foreach (var pid in panelIds)
                                    {
                                        var pEl = targetDoc.GetElement(pid);
                                        if (pEl is FamilyInstance pfi && BimBuilder.IsCurtainInsert(pfi))
                                            candidateInsIds.Add(pid);
                                    }
                                }
                            }
                            catch { }
                        }

                        if (candidateInsIds.Count > 0)
                        {
                            foreach (var insId in candidateInsIds)
                            {
                                var insEl = targetDoc.GetElement(insId);
                                if (!(insEl is FamilyInstance fi) || !TryGetPulledInstanceLocation(fi, out XYZ insPt, out LocationPoint flp))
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
                                        ["location"] = ctx.FromRevitXyz(XfPt(insPt))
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

                                    var wrappedIns = Wrap(fi, "family_instance", fiTrack, insFields);
                                    EnrichPulledDoorOrWindow(targetDoc, fi, wrappedIns, floorPlansByLevel, fallbackFloorPlan, ctx, linkXf);
                                    outElements.Add(wrappedIns);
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
                    double? floorThicknessMm = TryExtractHostThicknessMm(
                        f.FloorType,
                        f,
                        new[]
                        {
                            BuiltInParameter.FLOOR_ATTR_DEFAULT_THICKNESS_PARAM,
                            BuiltInParameter.FLOOR_ATTR_THICKNESS_PARAM,
                            BuiltInParameter.STRUCTURAL_FLOOR_CORE_THICKNESS
                        },
                        allowBboxZFallback: true);
                    if (floorThicknessMm.HasValue)
                    {
                        fields["thickness_mm"] = floorThicknessMm.Value;
                        TryRegisterPulledSystemType("floor", f.FloorType?.Name, floorThicknessMm, outSystemTypes, seenSystemTypeNames);
                    }
                    if (openingLoops.Count > 0)
                        fields["openings"] = openingLoops;
                    RoomBoundingHelper.ApplyPulledRoomBoundingField(fields, RoomBoundingHelper.TryReadFromElement(f));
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
                    double? ceilingThicknessMm = TryExtractHostThicknessMm(
                        typeEl as HostObjAttributes,
                        c,
                        new[] { BuiltInParameter.CEILING_THICKNESS },
                        allowBboxZFallback: true);
                    if (ceilingThicknessMm.HasValue)
                    {
                        fields["thickness_mm"] = ceilingThicknessMm.Value;
                        TryRegisterPulledSystemType("ceiling", typeEl?.Name, ceilingThicknessMm, outSystemTypes, seenSystemTypeNames);
                    }
                    if (openingLoops.Count > 0)
                        fields["openings"] = openingLoops;
                    RoomBoundingHelper.ApplyPulledRoomBoundingField(fields, RoomBoundingHelper.TryReadFromElement(c));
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

                    var (slopeDeg, edgeSlopes) = TryExtractRoofSlopes(targetDoc, r, sketchId);
                    if (slopeDeg.HasValue && slopeDeg.Value > 0.0)
                        fields["slope_deg"] = slopeDeg.Value;
                    if (edgeSlopes != null && edgeSlopes.Count > 0)
                        fields["edge_slopes"] = edgeSlopes;

                    double? roofThicknessMm = TryExtractHostThicknessMm(
                        r.RoofType,
                        r,
                        new[]
                        {
                            BuiltInParameter.ROOF_ATTR_DEFAULT_THICKNESS_PARAM,
                            BuiltInParameter.ROOF_ATTR_THICKNESS_PARAM
                        },
                        allowBboxZFallback: !slopeDeg.HasValue || slopeDeg.Value <= 0.01);
                    if (roofThicknessMm.HasValue)
                    {
                        fields["thickness_mm"] = roofThicknessMm.Value;
                        TryRegisterPulledSystemType("roof", r.RoofType?.Name, roofThicknessMm, outSystemTypes, seenSystemTypeNames);
                    }

                    RoomBoundingHelper.ApplyPulledRoomBoundingField(fields, RoomBoundingHelper.TryReadFromElement(r));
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
                            RoomBoundingHelper.ApplyPulledRoomBoundingField(fields, RoomBoundingHelper.TryReadFromElement(fi));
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
                        RoomBoundingHelper.ApplyPulledRoomBoundingField(fields, RoomBoundingHelper.TryReadFromElement(fi));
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
                    // Mullions and non-insert panels come back with their curtain wall, not as loose instances.
                    if ((fi is Mullion || (fi is Panel && !BimBuilder.IsCurtainInsert(fi))) && fi.Host is Wall) continue;

                    var track = ElementTracker.TryRead(fi);
                    // Only pull 3D model/component family instances that aren't already exported as Columns/Beams
                    // or owned by 2D drawings (OST_GenericAnnotation, OST_TitleBlocks, ViewSpecific instances)
                    if (trackedOnly && track == null) continue;
                    var catIdVal = fi.Category?.Id.Value ?? 0L;
                    bool isAnnotationCategory = fi.Category != null && fi.Category.CategoryType == CategoryType.Annotation;
                    if (ViewCoordProjector.ShouldSkipFamilyInstanceIn3DPull(
                            fi.ViewSpecific,
                            fi.Category != null ? (long?)catIdVal : null,
                            isAnnotationCategory) ||
                        catIdVal == (long)BuiltInCategory.OST_GenericAnnotation ||
                        catIdVal == (long)BuiltInCategory.OST_TitleBlocks)
                        continue;

                    if (catIdVal == (long)BuiltInCategory.OST_StructuralColumns ||
                        catIdVal == (long)BuiltInCategory.OST_Columns ||
                        catIdVal == (long)BuiltInCategory.OST_StructuralFraming)
                        continue;

                    if (!TryGetPulledInstanceLocation(fi, out XYZ fiPt, out LocationPoint lp)) continue;
                    try
                    {
                        var lvl = targetDoc.GetElement(fi.LevelId) as Level;
                        if (lvl == null && fi.Host is Wall hostWallLvl)
                            lvl = targetDoc.GetElement(hostWallLvl.LevelId) as Level;
                        var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["level"] = lvl?.Name ?? string.Empty,
                            ["location"] = ctx.FromRevitXyz(XfPt(fiPt)),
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

                        var wrappedFi = Wrap(fi, "family_instance", track, fields);
                        EnrichPulledDoorOrWindow(targetDoc, fi, wrappedFi, floorPlansByLevel, fallbackFloorPlan, ctx, linkXf);
                        outElements.Add(wrappedFi);
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, fi, "family_instance", ex);
                    }
                }
            }

            if (Want("RoomSeparators"))
            {
                var levelsByElev = new FilteredElementCollector(targetDoc)
                    .OfClass(typeof(Level))
                    .Cast<Level>()
                    .Select(l => (l.Name ?? string.Empty, l.ProjectElevation))
                    .ToList();

                foreach (Element sepEl in new FilteredElementCollector(targetDoc)
                    .OfCategory(BuiltInCategory.OST_RoomSeparationLines)
                    .WhereElementIsNotElementType())
                {
                    try
                    {
                        if (!(sepEl is CurveElement ce)) continue;
                        var curve = ce.GeometryCurve;
                        if (curve == null) continue;
                        var track = ElementTracker.TryRead(ce);
                        if (trackedOnly && track == null) continue;

                        var lvl = (ce.LevelId != null && ce.LevelId != ElementId.InvalidElementId)
                            ? targetDoc.GetElement(ce.LevelId) as Level
                            : null;
                        string levelName = lvl?.Name;
                        if (string.IsNullOrEmpty(levelName))
                        {
                            double zFt = double.NaN;
                            if (ce.SketchPlane != null)
                            {
                                try { zFt = ce.SketchPlane.GetPlane().Origin.Z; } catch { }
                            }
                            if (double.IsNaN(zFt))
                            {
                                if (curve.IsBound)
                                    zFt = curve.GetEndPoint(0).Z;
                                else if (curve is Arc unboundArc)
                                    zFt = unboundArc.Center.Z;
                            }
                            levelName = BimBuilder.ResolveNearestLevelNameByElevationFt(levelsByElev, zFt);
                        }

                        var irCurves = ExtractPulledRoomSeparatorCurves(curve, ctx, linkXf);
                        if (irCurves.Count == 0) continue;

                        string baseSyncKey = null;
                        for (int segIdx = 0; segIdx < irCurves.Count; segIdx++)
                        {
                            var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["level"] = levelName ?? string.Empty,
                                ["curve"] = irCurves[segIdx]
                            };
                            var wrapped = Wrap(ce, "room_separator", segIdx == 0 ? track : null, fields);
                            if (segIdx == 0)
                            {
                                baseSyncKey = JsonCodec.GetString(wrapped, "sync_key", string.Empty);
                            }
                            else
                            {
                                wrapped["sync_key"] = BuildRoomSeparatorSegmentSyncKey(baseSyncKey, segIdx, irCurves.Count);
                                elementSyncKeys[ce.Id.Value] = baseSyncKey;
                                if (wrapped.TryGetValue("revit", out var revObj) && revObj is Dictionary<string, object> revDict)
                                {
                                    revDict.Remove("unique_id");
                                }
                            }
                            outElements.Add(wrapped);
                        }
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, sepEl, "room_separator", ex);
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

        internal static double? ResolvePulledThicknessMm(
            double? compoundWidthFt,
            IEnumerable<double?> paramThicknessesFt = null,
            double? bboxThicknessFt = null)
        {
            const double minFt = 1e-6;
            if (compoundWidthFt.HasValue && !double.IsNaN(compoundWidthFt.Value) &&
                !double.IsInfinity(compoundWidthFt.Value) && compoundWidthFt.Value > minFt)
            {
                return Math.Round(compoundWidthFt.Value * ViewCoordProjector.MmPerFoot, 2);
            }

            if (paramThicknessesFt != null)
            {
                foreach (var cand in paramThicknessesFt)
                {
                    if (cand.HasValue && !double.IsNaN(cand.Value) &&
                        !double.IsInfinity(cand.Value) && cand.Value > minFt)
                    {
                        return Math.Round(cand.Value * ViewCoordProjector.MmPerFoot, 2);
                    }
                }
            }

            if (bboxThicknessFt.HasValue && !double.IsNaN(bboxThicknessFt.Value) &&
                !double.IsInfinity(bboxThicknessFt.Value) && bboxThicknessFt.Value > minFt)
            {
                return Math.Round(bboxThicknessFt.Value * ViewCoordProjector.MmPerFoot, 2);
            }

            return null;
        }

        internal static bool TryRegisterPulledSystemType(
            string kind,
            string typeName,
            double? thicknessMm,
            List<object> outSystemTypes,
            HashSet<string> seenSystemTypeKeys)
        {
            if (outSystemTypes == null || seenSystemTypeKeys == null)
                return false;

            string normKind = (kind ?? string.Empty).Trim().ToLowerInvariant();
            string normName = (typeName ?? string.Empty).Trim();
            if (string.IsNullOrEmpty(normKind) || string.IsNullOrEmpty(normName))
                return false;

            if (!thicknessMm.HasValue || double.IsNaN(thicknessMm.Value) ||
                double.IsInfinity(thicknessMm.Value) || thicknessMm.Value <= 0.0)
            {
                return false;
            }

            double roundedMm = Math.Round(thicknessMm.Value, 2);
            if (roundedMm <= 0.0)
                return false;

            string dedupKey = normKind + ":" + normName.ToLowerInvariant();
            if (!seenSystemTypeKeys.Add(dedupKey))
                return false;

            outSystemTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = normKind,
                ["name"] = normName,
                ["thickness_mm"] = roundedMm
            });
            return true;
        }

        private static double? TryGetCompoundStructureWidthFt(HostObjAttributes hostType)
        {
            if (hostType == null)
                return null;
            try
            {
                var cs = hostType.GetCompoundStructure();
                if (cs != null)
                {
                    double w = cs.GetWidth();
                    if (!double.IsNaN(w) && !double.IsInfinity(w) && w > 1e-6)
                        return w;
                }
            }
            catch { }
            return null;
        }

        private static double? TryExtractHostThicknessMm(
            HostObjAttributes hostType,
            Element instance,
            BuiltInParameter[] fallbackBips,
            bool allowBboxZFallback)
        {
            double? compoundWidthFt = TryGetCompoundStructureWidthFt(hostType);
            if (compoundWidthFt.HasValue)
                return ResolvePulledThicknessMm(compoundWidthFt);

            var paramCandidates = new List<double?>();
            if (fallbackBips != null)
            {
                foreach (var bip in fallbackBips)
                {
                    var pInst = instance?.get_Parameter(bip);
                    if (pInst != null && pInst.HasValue && pInst.StorageType == StorageType.Double)
                        paramCandidates.Add(pInst.AsDouble());

                    var pType = hostType?.get_Parameter(bip);
                    if (pType != null && pType.HasValue && pType.StorageType == StorageType.Double)
                        paramCandidates.Add(pType.AsDouble());
                }
            }

            double? bboxThicknessFt = null;
            if (allowBboxZFallback && instance != null)
            {
                try
                {
                    var bb = instance.get_BoundingBox(null);
                    if (bb != null && bb.Min != null && bb.Max != null)
                    {
                        double dz = bb.Max.Z - bb.Min.Z;
                        if (!double.IsNaN(dz) && !double.IsInfinity(dz) && dz > 1e-6)
                            bboxThicknessFt = dz;
                    }
                }
                catch { }
            }

            return ResolvePulledThicknessMm(null, paramCandidates, bboxThicknessFt);
        }

        private static void EnrichPulledDoorOrWindow(
            Document doc,
            FamilyInstance fi,
            Dictionary<string, object> obj,
            Dictionary<long, ViewPlan> floorPlansByLevel,
            ViewPlan fallbackFloorPlan,
            CoordContext ctx,
            Transform linkXf)
        {
            if (fi == null || obj == null || fi.Category == null)
                return;

            long catId = fi.Category.Id.Value;
            bool isDoor = catId == (long)BuiltInCategory.OST_Doors;
            bool isWindow = catId == (long)BuiltInCategory.OST_Windows;
            if (!isDoor && !isWindow)
                return;

            double widthFt = TryReadInsertDimensionFt(fi, isHeight: false);
            double heightFt = TryReadInsertDimensionFt(fi, isHeight: true);
            double? widthMm = widthFt > 1e-4 ? (double?)(widthFt * ViewCoordProjector.MmPerFoot) : null;
            double? heightMm = heightFt > 1e-4 ? (double?)(heightFt * ViewCoordProjector.MmPerFoot) : null;
            ApplyPulledOpeningDimensions(obj, widthMm, heightMm);

            if (isDoor && DrawingQa.TryExtractDoorSwingHinge(
                doc, fi, floorPlansByLevel, fallbackFloorPlan, ctx, linkXf,
                out var hingeXyMm, out string hingeSide))
            {
                ApplyPulledDoorHingeExtensions(obj, hingeXyMm, hingeSide);
            }
        }

        internal static void ApplyPulledOpeningDimensions(
            Dictionary<string, object> obj,
            double? widthMm,
            double? heightMm)
        {
            if (obj == null)
                return;

            bool hasW = widthMm.HasValue && !double.IsNaN(widthMm.Value) && !double.IsInfinity(widthMm.Value) && widthMm.Value > 0.0;
            bool hasH = heightMm.HasValue && !double.IsNaN(heightMm.Value) && !double.IsInfinity(heightMm.Value) && heightMm.Value > 0.0;
            if (!hasW && !hasH)
                return;

            if (!obj.TryGetValue("parameters", out var pObj) || !(pObj is Dictionary<string, object> paramMap))
            {
                paramMap = new Dictionary<string, object>(StringComparer.Ordinal);
                obj["parameters"] = paramMap;
            }

            if (hasW && !paramMap.ContainsKey("Width"))
            {
                paramMap["Width"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["value"] = Math.Round(widthMm.Value, 2),
                    ["unit"] = "mm"
                };
            }
            if (hasH && !paramMap.ContainsKey("Height"))
            {
                paramMap["Height"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["value"] = Math.Round(heightMm.Value, 2),
                    ["unit"] = "mm"
                };
            }

            if (hasW && hasH)
            {
                if (!obj.TryGetValue("extensions", out var extObj) || !(extObj is Dictionary<string, object> extMap))
                {
                    extMap = new Dictionary<string, object>(StringComparer.Ordinal);
                    obj["extensions"] = extMap;
                }
                extMap["opening_dims_mm"] = new List<object>
                {
                    Math.Round(widthMm.Value, 2),
                    Math.Round(heightMm.Value, 2)
                };
            }
        }

        internal static void ApplyPulledDoorHingeExtensions(
            Dictionary<string, object> obj,
            (double XMm, double YMm) hingeXyMm,
            string hingeSide)
        {
            if (obj == null)
                return;

            if (!obj.TryGetValue("extensions", out var extObj) || !(extObj is Dictionary<string, object> extMap))
            {
                extMap = new Dictionary<string, object>(StringComparer.Ordinal);
                obj["extensions"] = extMap;
            }
            extMap["hinge_xy_mm"] = new List<object>
            {
                Math.Round(hingeXyMm.XMm, 2),
                Math.Round(hingeXyMm.YMm, 2)
            };
            if (!string.IsNullOrWhiteSpace(hingeSide))
                extMap["hinge_side"] = hingeSide.Trim();
        }

        private static double TryReadInsertDimensionFt(Element ins, bool isHeight)
        {
            var bips = isHeight
                ? new[] { BuiltInParameter.DOOR_HEIGHT, BuiltInParameter.WINDOW_HEIGHT, BuiltInParameter.FAMILY_HEIGHT_PARAM, BuiltInParameter.GENERIC_HEIGHT }
                : new[] { BuiltInParameter.DOOR_WIDTH, BuiltInParameter.WINDOW_WIDTH, BuiltInParameter.FAMILY_WIDTH_PARAM, BuiltInParameter.GENERIC_WIDTH };

            Element typeEl = (ins is FamilyInstance fi) ? fi.Symbol : null;
            foreach (var bip in bips)
            {
                var pInst = ins.get_Parameter(bip);
                if (pInst != null && pInst.HasValue && pInst.StorageType == StorageType.Double)
                {
                    double v = pInst.AsDouble();
                    if (v > 1e-4) return v;
                }
                var pType = typeEl?.get_Parameter(bip);
                if (pType != null && pType.HasValue && pType.StorageType == StorageType.Double)
                {
                    double v = pType.AsDouble();
                    if (v > 1e-4) return v;
                }
            }

            string paramName = isHeight ? "Height" : "Width";
            var npInst = ins.LookupParameter(paramName);
            if (npInst != null && npInst.HasValue && npInst.StorageType == StorageType.Double)
            {
                double v = npInst.AsDouble();
                if (v > 1e-4) return v;
            }
            var npType = typeEl?.LookupParameter(paramName);
            if (npType != null && npType.HasValue && npType.StorageType == StorageType.Double)
            {
                double v = npType.AsDouble();
                if (v > 1e-4) return v;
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
            if (!string.IsNullOrEmpty(track?.OriginOwner))
                revitMeta["origin_owner"] = track.OriginOwner;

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

        private static (double? ScalarSlopeDeg, List<Dictionary<string, object>> EdgeSlopesField) TryExtractRoofSlopes(
            Document doc,
            FootPrintRoof roof,
            ElementId sketchId)
        {
            if (doc == null || roof == null || sketchId == null || sketchId == ElementId.InvalidElementId)
                return (null, null);
            var sketch = doc.GetElement(sketchId) as Sketch;
            if (sketch == null || sketch.Profile == null || sketch.Profile.Size == 0)
                return (null, null);

            var outerSegments = new List<RoofEdgeSegment2d>();
            foreach (Curve c in sketch.Profile.get_Item(0))
                outerSegments.Add(BimBuilder.ToRoofEdgeSegment2d(c));
            if (outerSegments.Count == 0)
                return (null, null);

            var sketchCurves = new List<ModelCurve>();
            var sketchSegments = new List<RoofEdgeSegment2d>();
            foreach (var eid in sketch.GetAllElements())
            {
                if (doc.GetElement(eid) is ModelCurve mc && !mc.IsReferenceLine)
                {
                    sketchCurves.Add(mc);
                    sketchSegments.Add(BimBuilder.ToRoofEdgeSegment2d(mc.GeometryCurve));
                }
            }
            if (sketchCurves.Count == 0)
                return (null, null);

            int[] matched = RoofSlopeHelper.MatchCurvesToBoundaryEdges(outerSegments, sketchSegments);
            var orderedEdges = new List<RoofEdgeSlope>(outerSegments.Count);
            for (int i = 0; i < outerSegments.Count; i++)
            {
                int mcIdx = matched[i];
                if (mcIdx < 0 || mcIdx >= sketchCurves.Count)
                {
                    orderedEdges.Add(RoofEdgeSlope.Gable);
                    continue;
                }
                var mc = sketchCurves[mcIdx];
                try
                {
                    if (roof.get_DefinesSlope(mc))
                    {
                        double tanSlope = roof.get_SlopeAngle(mc);
                        if (tanSlope > 1e-6)
                        {
                            double deg = Math.Round(Math.Atan(tanSlope) * 180.0 / Math.PI, 3);
                            orderedEdges.Add(new RoofEdgeSlope(true, deg));
                        }
                        else
                        {
                            orderedEdges.Add(RoofEdgeSlope.Gable);
                        }
                    }
                    else
                    {
                        orderedEdges.Add(RoofEdgeSlope.Gable);
                    }
                }
                catch
                {
                    orderedEdges.Add(RoofEdgeSlope.Gable);
                }
            }

            return RoofSlopeHelper.SummarizePulledEdgeSlopes(orderedEdges);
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

        internal static string BuildRoomSeparatorSegmentSyncKey(string baseSyncKey, int segmentIndex, int segmentCount)
        {
            string key = baseSyncKey ?? string.Empty;
            if (segmentCount <= 1 || segmentIndex <= 0)
                return key;
            return $"{key}/seg/{segmentIndex}";
        }

        /// <summary>
        /// Splits a closed/full-circle arc into two valid 180-degree <c>arc</c> curves with distinct
        /// start/end endpoints so every emitted <c>room_separator</c> conforms to IR v0.3 schema and round-trips.
        /// </summary>
        internal static List<Dictionary<string, object>> SplitClosedArcIntoTwoRoomSeparatorArcs(
            double[] center,
            double radius,
            double[] xAxis,
            double[] yAxis)
        {
            var result = new List<Dictionary<string, object>>();
            if (center == null || center.Length < 3 || xAxis == null || xAxis.Length < 3 || yAxis == null || yAxis.Length < 3)
                return result;
            if (double.IsNaN(radius) || double.IsInfinity(radius) || radius <= 1e-6)
                return result;

            double xLen = Math.Sqrt(xAxis[0] * xAxis[0] + xAxis[1] * xAxis[1] + xAxis[2] * xAxis[2]);
            double yLen = Math.Sqrt(yAxis[0] * yAxis[0] + yAxis[1] * yAxis[1] + yAxis[2] * yAxis[2]);
            if (xLen <= 1e-9 || yLen <= 1e-9)
                return result;

            double ux = xAxis[0] / xLen, uy = xAxis[1] / xLen, uz = xAxis[2] / xLen;
            double vx = yAxis[0] / yLen, vy = yAxis[1] / yLen, vz = yAxis[2] / yLen;

            List<object> Pt(double sU, double sV) => new List<object>
            {
                Math.Round(center[0] + radius * (sU * ux + sV * vx), 4),
                Math.Round(center[1] + radius * (sU * uy + sV * vy), 4),
                Math.Round(center[2] + radius * (sU * uz + sV * vz), 4)
            };

            var p0 = Pt(1.0, 0.0);
            var p90 = Pt(0.0, 1.0);
            var p180 = Pt(-1.0, 0.0);
            var p270 = Pt(0.0, -1.0);

            result.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "arc",
                ["start"] = p0,
                ["mid"] = p90,
                ["end"] = p180
            });
            result.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "arc",
                ["start"] = new List<object>(p180),
                ["mid"] = p270,
                ["end"] = new List<object>(p0)
            });
            return result;
        }

        /// <summary>
        /// Converts a tessellated 3D polyline (e.g. from a Revit <c>NurbSpline</c> or <c>Ellipse</c> room separator)
        /// into valid IR <c>line</c> curves with non-zero horizontal length.
        /// </summary>
        internal static List<Dictionary<string, object>> TessellatePolylineToRoomSeparatorLines(
            IReadOnlyList<double[]> points,
            double minHorizontalLen = 1e-3)
        {
            var result = new List<Dictionary<string, object>>();
            if (points == null || points.Count < 2)
                return result;

            double[] prev = null;
            for (int i = 0; i < points.Count; i++)
            {
                var cur = points[i];
                if (cur == null || cur.Length < 3) continue;
                if (double.IsNaN(cur[0]) || double.IsInfinity(cur[0]) ||
                    double.IsNaN(cur[1]) || double.IsInfinity(cur[1]) ||
                    double.IsNaN(cur[2]) || double.IsInfinity(cur[2]))
                    continue;

                if (prev == null)
                {
                    prev = cur;
                    continue;
                }

                double dx = cur[0] - prev[0];
                double dy = cur[1] - prev[1];
                if (Math.Sqrt(dx * dx + dy * dy) < minHorizontalLen)
                    continue;

                result.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "line",
                    ["start"] = new List<object> { prev[0], prev[1], prev[2] },
                    ["end"] = new List<object> { cur[0], cur[1], cur[2] }
                });
                prev = cur;
            }
            return result;
        }

        private static List<Dictionary<string, object>> ExtractPulledRoomSeparatorCurves(
            Curve rawCurve,
            CoordContext ctx,
            Transform linkXf)
        {
            var result = new List<Dictionary<string, object>>();
            if (rawCurve == null)
                return result;

            Curve curve = (linkXf != null && !linkXf.IsIdentity)
                ? rawCurve.CreateTransformed(linkXf)
                : rawCurve;

            if (curve is Line line && line.IsBound)
            {
                var p0 = line.GetEndPoint(0);
                var p1 = line.GetEndPoint(1);
                if (Math.Sqrt((p1.X - p0.X) * (p1.X - p0.X) + (p1.Y - p0.Y) * (p1.Y - p0.Y)) > 1e-6)
                {
                    result.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["type"] = "line",
                        ["start"] = ctx.FromRevitXyz(p0),
                        ["end"] = ctx.FromRevitXyz(p1)
                    });
                }
                return result;
            }

            if (curve is Arc arc)
            {
                bool isClosedOrUnbound = !arc.IsBound
                    || arc.GetEndPoint(0).DistanceTo(arc.GetEndPoint(1)) <= 1e-4;
                if (isClosedOrUnbound)
                {
                    var cList = ctx.FromRevitXyz(arc.Center);
                    var xList = ctx.FromRevitVector(arc.XDirection);
                    var yList = ctx.FromRevitVector(arc.YDirection);
                    var center = new[] { Convert.ToDouble(cList[0]), Convert.ToDouble(cList[1]), Convert.ToDouble(cList[2]) };
                    var xAxis = new[] { Convert.ToDouble(xList[0]), Convert.ToDouble(xList[1]), Convert.ToDouble(xList[2]) };
                    var yAxis = new[] { Convert.ToDouble(yList[0]), Convert.ToDouble(yList[1]), Convert.ToDouble(yList[2]) };
                    return SplitClosedArcIntoTwoRoomSeparatorArcs(center, ctx.FromFeet(arc.Radius), xAxis, yAxis);
                }

                var s = arc.GetEndPoint(0);
                var m = arc.Evaluate(0.5, true);
                var e = arc.GetEndPoint(1);
                if (Math.Sqrt((e.X - s.X) * (e.X - s.X) + (e.Y - s.Y) * (e.Y - s.Y)) > 1e-6)
                {
                    result.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["type"] = "arc",
                        ["start"] = ctx.FromRevitXyz(s),
                        ["mid"] = ctx.FromRevitXyz(m),
                        ["end"] = ctx.FromRevitXyz(e)
                    });
                }
                return result;
            }

            // NurbSpline, Ellipse, HermiteSpline, or any other Revit curve: tessellate into schema-valid line chords.
            IList<XYZ> sampled = null;
            if (curve.IsBound)
            {
                sampled = curve.Tessellate();
            }
            else if (curve.IsCyclic)
            {
                const int steps = 32;
                double period = curve.Period;
                var pts = new List<XYZ>(steps + 1);
                for (int i = 0; i <= steps; i++)
                    pts.Add(curve.Evaluate(period * i / steps, false));
                sampled = pts;
            }

            if (sampled == null || sampled.Count < 2)
                return result;

            var docPts = new List<double[]>(sampled.Count);
            foreach (var pt in sampled)
            {
                var pList = ctx.FromRevitXyz(pt);
                docPts.Add(new[] { Convert.ToDouble(pList[0]), Convert.ToDouble(pList[1]), Convert.ToDouble(pList[2]) });
            }
            return TessellatePolylineToRoomSeparatorLines(docPts);
        }
    }
}
