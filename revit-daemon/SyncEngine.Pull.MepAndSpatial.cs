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
        private static void PullMepAndSpatialFromDocument(
            Document targetDoc,
            CoordContext ctx,
            Transform linkXf,
            Dictionary<string, object> linkMeta,
            HashSet<string> cats,
            bool trackedOnly,
            List<object> outElements,
            List<object> outDiagnostics,
            Dictionary<long, string> elementSyncKeys,
            HashSet<long> emittedInsertElementIds,
            Dictionary<long, ViewPlan> floorPlansByLevel,
            ViewPlan fallbackFloorPlan,
            Func<Element, string, TrackRecord, Dictionary<string, object>, Dictionary<string, object>> Wrap,
            ref bool pulledAnyMep)
        {
            bool Want(string name) => cats.Contains("all") || cats.Contains(name);
            bool isLink = linkMeta != null;
            string linkSlug = isLink ? SlugifyKey(Convert.ToString(linkMeta["link_name"])) : null;

            XYZ XfPt(XYZ pt) => (linkXf != null && !linkXf.IsIdentity) ? linkXf.OfPoint(pt) : pt;
            XYZ XfVec(XYZ v) => (v != null && linkXf != null && !linkXf.IsIdentity) ? linkXf.OfVector(v) : v;

            var emittedMepEquipmentIds = new HashSet<long>();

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
