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

            PullMepAndSpatialFromDocument(
                targetDoc,
                ctx,
                linkXf,
                linkMeta,
                cats,
                trackedOnly,
                outElements,
                outDiagnostics,
                elementSyncKeys,
                emittedInsertElementIds,
                floorPlansByLevel,
                fallbackFloorPlan,
                Wrap,
                ref pulledAnyMep);
        }
    }
}
