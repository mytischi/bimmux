using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Structure;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Structural &amp; component element builders: columns (vertical &amp; slanted), beams,
    /// family instances (point, hosted, adaptive), direct shapes, and loadable component families.
    /// </summary>
    internal static partial class BimBuilder
    {
        private static BimApplyItemResult UpsertColumn(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var topLevelName = JsonCodec.GetString(el, "top_level");
            Level topLevel = !string.IsNullOrEmpty(topLevelName) ? ResolveLevel(b, topLevelName, syncKey) : null;
            double topOffsetFt = b.Ctx.ToFeet(GetDouble(el, "top_offset", 0.0));
            bool structural = JsonCodec.GetBool(el, "structural", true);
            var basePt = b.Ctx.ToRevitXyz(GeometryConverter.GetList(el, "base_point"));
            double rotDeg = GetDouble(el, "rotation_deg", 0.0);

            XYZ topPt = null;
            if (el.TryGetValue("top_point", out var tpObj) && tpObj is IList<object> tpList && tpList.Count == 3)
                topPt = b.Ctx.ToRevitXyz(tpList);

            bool isSlanted = false;
            if (topPt != null)
            {
                double dx = topPt.X - basePt.X;
                double dy = topPt.Y - basePt.Y;
                double horizDist = Math.Sqrt(dx * dx + dy * dy);
                if (horizDist > 1e-4 && basePt.DistanceTo(topPt) > b.ShortCurveTol)
                    isSlanted = true;
            }

            double? heightFt = null;
            double? rawHeight = TryGetOptionalDouble(el, "height");
            if (rawHeight.HasValue && rawHeight.Value > 0.0)
            {
                heightFt = b.Ctx.ToFeet(rawHeight.Value);
            }
            else if (topPt != null && !isSlanted)
            {
                double dz = topPt.Z - basePt.Z;
                if (dz > b.ShortCurveTol)
                    heightFt = dz;
            }

            var symbol = ResolveFamilySymbol(
                b,
                JsonCodec.GetString(el, "family_name"),
                JsonCodec.GetString(el, "type_name"),
                (structural || isSlanted) ? BuiltInCategory.OST_StructuralColumns : BuiltInCategory.OST_Columns,
                syncKey,
                altCategory: (structural || isSlanted) ? BuiltInCategory.OST_Columns : BuiltInCategory.OST_StructuralColumns);

            if (!symbol.IsActive)
            {
                symbol.Activate();
                b.Doc.Regenerate();
            }

            FamilyInstance col;
            string action;

            if (isSlanted)
            {
                var slantLine = Line.CreateBound(basePt, topPt);
                if (existing?.Element is FamilyInstance existingSlanted && existingSlanted.Location is LocationCurve existingLc)
                {
                    col = existingSlanted;
                    if (col.GetTypeId() != symbol.Id)
                        col.ChangeTypeId(symbol.Id);
                    existingLc.Curve = slantLine;
                    var baseLvlParam = col.get_Parameter(BuiltInParameter.FAMILY_BASE_LEVEL_PARAM);
                    if (baseLvlParam != null && !baseLvlParam.IsReadOnly && col.LevelId != level.Id)
                        baseLvlParam.Set(level.Id);
                    action = "updated_in_place";
                }
                else
                {
                    bool recreated = false;
                    if (existing?.Element != null)
                    {
                        b.Doc.Delete(existing.Element.Id);
                        recreated = true;
                    }
                    col = b.Doc.Create.NewFamilyInstance(slantLine, symbol, level, StructuralType.Column);
                    action = recreated ? "recreated" : "created";
                }

                if (Math.Abs(rotDeg) > 1e-6)
                {
                    var rotParam = col.get_Parameter(BuiltInParameter.STRUCTURAL_BEND_DIR_ANGLE);
                    if (rotParam != null && !rotParam.IsReadOnly)
                        rotParam.Set(rotDeg * Math.PI / 180.0);
                }

                return new BimApplyItemResult { Element = col, Action = action };
            }

            // Vertical column path
            if (existing?.Element is FamilyInstance existingCol && existingCol.Location is LocationPoint lp)
            {
                col = existingCol;
                if (col.GetTypeId() != symbol.Id)
                    col.ChangeTypeId(symbol.Id);

                ApplyVerticalColumnLevels(b.Doc, col, level, topLevel, topOffsetFt, heightFt);

                var curPt = (col.Location as LocationPoint)?.Point ?? lp.Point;
                var deltaXy = new XYZ(basePt.X - curPt.X, basePt.Y - curPt.Y, 0.0);
                if (deltaXy.GetLength() > 1e-6)
                    ElementTransformUtils.MoveElement(b.Doc, col.Id, deltaXy);

                double targetRad = rotDeg * Math.PI / 180.0;
                if (SyncEngine.TryExtractFamilyInstanceRotationRad(col, lp, out double currentRad, out _))
                {
                    double deltaRad = NormalizeAngleRad(targetRad - currentRad);
                    if (Math.Abs(deltaRad) > 1e-6)
                    {
                        var pivot = (col.Location as LocationPoint)?.Point ?? new XYZ(basePt.X, basePt.Y, curPt.Z);
                        var axis = Line.CreateBound(pivot, pivot + XYZ.BasisZ);
                        ElementTransformUtils.RotateElement(b.Doc, col.Id, axis, deltaRad);
                    }
                }

                action = "updated_in_place";
            }
            else
            {
                bool recreated = false;
                if (existing?.Element != null)
                {
                    b.Doc.Delete(existing.Element.Id);
                    recreated = true;
                }

                col = b.Doc.Create.NewFamilyInstance(
                    basePt,
                    symbol,
                    level,
                    structural ? StructuralType.Column : StructuralType.NonStructural);

                ApplyVerticalColumnLevels(b.Doc, col, level, topLevel, topOffsetFt, heightFt);

                if (Math.Abs(rotDeg) > 1e-6)
                {
                    var pivot = (col.Location as LocationPoint)?.Point ?? basePt;
                    var axis = Line.CreateBound(pivot, pivot + XYZ.BasisZ);
                    ElementTransformUtils.RotateElement(b.Doc, col.Id, axis, rotDeg * Math.PI / 180.0);
                }
                action = recreated ? "recreated" : "created";
            }

            return new BimApplyItemResult { Element = col, Action = action };
        }

        /// <summary>
        /// Pure-managed target calculation for vertical column top constraints (unit-tested without RevitAPI).
        /// When a top level is bound, top_offset is applied directly relative to that top level.
        /// Otherwise top offset is derived from baseOffsetFt + heightFt relative to the base level.
        /// </summary>
        internal static (bool HasTopTarget, double TargetTopOffsetFt) ComputeVerticalColumnTopTarget(
            bool hasTopLevel,
            double baseOffsetFt,
            double topOffsetFt,
            double? heightFt)
        {
            bool hasTopTarget = hasTopLevel || (heightFt.HasValue && heightFt.Value > 0.0);
            double targetTopOff = hasTopLevel
                ? topOffsetFt
                : (baseOffsetFt + (heightFt ?? 0.0));
            return (hasTopTarget, targetTopOff);
        }

        private static void ApplyVerticalColumnLevels(Document doc, FamilyInstance col, Level baseLevel, Level topLevel, double topOffsetFt, double? heightFt)
        {
            var baseLvlParam = col.get_Parameter(BuiltInParameter.FAMILY_BASE_LEVEL_PARAM);
            var baseOffParam = col.get_Parameter(BuiltInParameter.FAMILY_BASE_LEVEL_OFFSET_PARAM);
            var topLvlParam = col.get_Parameter(BuiltInParameter.FAMILY_TOP_LEVEL_PARAM);
            var topOffParam = col.get_Parameter(BuiltInParameter.FAMILY_TOP_LEVEL_OFFSET_PARAM);

            double baseOffFt = baseOffParam?.AsDouble() ?? 0.0;

            var (hasTopTarget, targetTopOff) = ComputeVerticalColumnTopTarget(topLevel != null, baseOffFt, topOffsetFt, heightFt);
            Level targetTopLvl = topLevel ?? baseLevel;

            double curTopZ = double.MaxValue;
            if (topLvlParam != null)
            {
                var curTopId = topLvlParam.AsElementId();
                var curTopLvl = (curTopId != null && curTopId != ElementId.InvalidElementId) ? doc.GetElement(curTopId) as Level : null;
                if (curTopLvl != null)
                    curTopZ = curTopLvl.Elevation + (topOffParam?.AsDouble() ?? 0.0);
            }

            double targetBaseZ = baseLevel.Elevation + baseOffFt;

            void SetBase()
            {
                if (baseLvlParam != null && !baseLvlParam.IsReadOnly && baseLvlParam.AsElementId() != baseLevel.Id)
                    baseLvlParam.Set(baseLevel.Id);
            }

            void SetTop()
            {
                if (!hasTopTarget) return;
                if (topLvlParam != null && !topLvlParam.IsReadOnly && topOffParam != null && !topOffParam.IsReadOnly)
                {
                    double curOff = topOffParam.AsDouble();
                    if (targetTopOff > curOff)
                    {
                        topOffParam.Set(targetTopOff);
                        if (topLvlParam.AsElementId() != targetTopLvl.Id)
                            topLvlParam.Set(targetTopLvl.Id);
                    }
                    else
                    {
                        if (topLvlParam.AsElementId() != targetTopLvl.Id)
                            topLvlParam.Set(targetTopLvl.Id);
                        topOffParam.Set(targetTopOff);
                    }
                }
                else
                {
                    if (topLvlParam != null && !topLvlParam.IsReadOnly)
                        topLvlParam.Set(targetTopLvl.Id);
                    if (topOffParam != null && !topOffParam.IsReadOnly)
                        topOffParam.Set(targetTopOff);
                }
            }

            // Avoid momentarily placing top <= base when moving a column upward between levels
            if (hasTopTarget && targetBaseZ >= curTopZ - 1e-4)
            {
                SetTop();
                SetBase();
            }
            else
            {
                SetBase();
                SetTop();
            }
        }

        private static BimApplyItemResult UpsertBeam(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var curve = GeometryConverter.ToRevitCurve(JsonCodec.GetObject(el, "curve"), b.Ctx, b.ShortCurveTol);

            var symbol = ResolveFamilySymbol(
                b,
                JsonCodec.GetString(el, "family_name"),
                JsonCodec.GetString(el, "type_name"),
                BuiltInCategory.OST_StructuralFraming,
                syncKey);

            if (!symbol.IsActive)
            {
                symbol.Activate();
                b.Doc.Regenerate();
            }

            if (existing?.Element is FamilyInstance existingBeam)
            {
                if (existingBeam.GetTypeId() != symbol.Id)
                    existingBeam.ChangeTypeId(symbol.Id);
                if (existingBeam.Location is LocationCurve lc)
                    lc.Curve = curve;
                return new BimApplyItemResult { Element = existingBeam, Action = "updated_in_place" };
            }

            var created = b.Doc.Create.NewFamilyInstance(curve, symbol, level, StructuralType.Beam);
            return new BimApplyItemResult { Element = created, Action = "created" };
        }

        private static BimApplyItemResult UpsertFamilyInstance(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            FamilySymbol symbol = null;
            string famRef = JsonCodec.GetString(el, "family_ref");
            string typeRef = JsonCodec.GetString(el, "type_ref") ?? JsonCodec.GetString(el, "type_name");
            if (!string.IsNullOrWhiteSpace(famRef))
            {
                if (!string.IsNullOrWhiteSpace(typeRef))
                    b.ResolvedFamilySymbols.TryGetValue(MakeFamilySymbolLookupKey(famRef, typeRef), out symbol);
                if (symbol == null)
                    b.ResolvedFamilySymbols.TryGetValue(MakeFamilySymbolLookupKey(famRef, null), out symbol);
                if (symbol != null && !symbol.IsValidObject)
                    symbol = null;
            }
            if (symbol == null)
            {
                symbol = ResolveFamilySymbol(
                    b,
                    JsonCodec.GetString(el, "family_name"),
                    JsonCodec.GetString(el, "type_name"),
                    null,
                    syncKey);
            }

            if (!symbol.IsActive)
            {
                symbol.Activate();
                b.Doc.Regenerate();
            }

            // Adaptive component path
            if (el.TryGetValue("adaptive_points", out var apObj) && apObj is IList<object> rawPts && rawPts.Count > 0)
            {
                FamilyInstance inst;
                string action;
                if (existing?.Element is FamilyInstance existingAdp)
                {
                    inst = existingAdp;
                    if (inst.GetTypeId() != symbol.Id)
                        inst.ChangeTypeId(symbol.Id);
                    action = "updated_in_place";
                }
                else
                {
                    inst = AdaptiveComponentInstanceUtils.CreateAdaptiveComponentInstance(b.Doc, symbol);
                    action = "created";
                }

                var ptIds = AdaptiveComponentInstanceUtils.GetInstancePlacementPointElementRefIds(inst);
                int count = Math.Min(ptIds.Count, rawPts.Count);
                for (int i = 0; i < count; i++)
                {
                    var refPt = b.Doc.GetElement(ptIds[i]) as ReferencePoint;
                    if (refPt != null)
                        refPt.Position = b.Ctx.ToRevitXyz(rawPts[i] as IList<object>);
                }

                return new BimApplyItemResult { Element = inst, Action = action };
            }

            // Standard point / hosted placement
            var loc = b.Ctx.ToRevitXyz(GeometryConverter.GetList(el, "location"));
            var levelName = JsonCodec.GetString(el, "level");
            Level level = !string.IsNullOrEmpty(levelName) ? ResolveLevel(b, levelName, syncKey) : null;
            var hostKey = JsonCodec.GetString(el, "host_sync_key");
            Element host = (!string.IsNullOrEmpty(hostKey) && b.ElementsBySyncKey.TryGetValue(hostKey, out var h)) ? h : null;
            var hostFaceObj = JsonCodec.GetObject(el, "host_face");
            double rotDeg = GetDouble(el, "rotation_deg", 0.0);
            XYZ desiredFacing = TryReadDirectionVector(b.Ctx, el, "facing");
            XYZ desiredHand = TryReadDirectionVector(b.Ctx, el, "hand");

            // Face-hosted placement path (BIMCraft HostRef::Face -> Revit HostObjectUtils face reference)
            if (hostFaceObj != null && hostFaceObj.Count > 0 && host is HostObject faceHostObj)
            {
                string faceRole = (JsonCodec.GetString(hostFaceObj, "face", "exterior") ?? "exterior").Trim().ToLowerInvariant();
                Reference faceRef = ResolveHostFaceReference(faceHostObj, faceRole);
                if (faceRef != null)
                {
                    if (existing?.Element is FamilyInstance existingFaceInst &&
                        existingFaceInst.Host != null && existingFaceInst.Host.Id == faceHostObj.Id)
                    {
                        if (existingFaceInst.GetTypeId() != symbol.Id)
                            existingFaceInst.ChangeTypeId(symbol.Id);
                        if (existingFaceInst.Location is LocationPoint flp)
                        {
                            var delta = loc - flp.Point;
                            if (delta.GetLength() > 1e-6)
                                ElementTransformUtils.MoveElement(b.Doc, existingFaceInst.Id, delta);
                        }
                        return new BimApplyItemResult { Element = existingFaceInst, Action = "updated_in_place" };
                    }

                    bool faceRecreated = false;
                    if (existing?.Element != null)
                    {
                        b.Doc.Delete(existing.Element.Id);
                        faceRecreated = true;
                    }

                    XYZ refDir = ComputeFaceHostReferenceDirection(faceHostObj, faceRef, rotDeg);
                    XYZ placePt = ProjectPointOntoHostFace(faceHostObj, faceRef, loc);
                    var faceCreated = b.Doc.Create.NewFamilyInstance(faceRef, placePt, refDir, symbol);
                    double faceOff = GetDouble(hostFaceObj, "offset", 0.0);
                    if (Math.Abs(faceOff) > 1e-6)
                    {
                        var offP = faceCreated.get_Parameter(BuiltInParameter.INSTANCE_FREE_HOST_OFFSET_PARAM);
                        if (offP != null && !offP.IsReadOnly)
                            offP.Set(b.Ctx.ToFeet(faceOff));
                    }
                    return new BimApplyItemResult { Element = faceCreated, Action = faceRecreated ? "recreated" : "created" };
                }
            }

            bool recreated = false;
            if (existing?.Element is FamilyInstance existingInst)
            {
                bool hostChanged =
                    (host != null && (existingInst.Host == null || existingInst.Host.Id != host.Id)) ||
                    (string.IsNullOrEmpty(hostKey) && existingInst.Host != null);

                if (!hostChanged)
                {
                    if (existingInst.GetTypeId() != symbol.Id)
                        existingInst.ChangeTypeId(symbol.Id);

                    if (existingInst.Host == null)
                    {
                        AlignUnhostedFamilyInstanceLocation(b.Doc, existingInst, loc, level);

                        double targetRad = rotDeg * Math.PI / 180.0;
                        if (existingInst.Location is LocationPoint lpRot &&
                            SyncEngine.TryExtractFamilyInstanceRotationRad(existingInst, lpRot, out double currentRad, out _))
                        {
                            double deltaRad = NormalizeAngleRad(targetRad - currentRad);
                            if (Math.Abs(deltaRad) > 1e-6)
                            {
                                var curPt = (existingInst.Location as LocationPoint)?.Point ?? loc;
                                var axis = Line.CreateBound(curPt, curPt + XYZ.BasisZ);
                                ElementTransformUtils.RotateElement(b.Doc, existingInst.Id, axis, deltaRad);
                            }
                        }
                    }
                    else
                    {
                        if (level != null)
                        {
                            var lvlParam = existingInst.get_Parameter(BuiltInParameter.FAMILY_LEVEL_PARAM)
                                ?? existingInst.get_Parameter(BuiltInParameter.SCHEDULE_LEVEL_PARAM);
                            if (lvlParam != null && !lvlParam.IsReadOnly && existingInst.LevelId != level.Id)
                                lvlParam.Set(level.Id);
                        }

                        if (existingInst.Location is LocationPoint lp)
                        {
                            var delta = loc - lp.Point;
                            if (delta.GetLength() > 1e-6)
                                ElementTransformUtils.MoveElement(b.Doc, existingInst.Id, delta);
                        }
                    }

                    if (el.TryGetValue("sill_height", out var sillUpdObj) && sillUpdObj != null)
                    {
                        var sillP = existingInst.get_Parameter(BuiltInParameter.INSTANCE_SILL_HEIGHT_PARAM);
                        if (sillP != null && !sillP.IsReadOnly)
                            sillP.Set(b.Ctx.ToFeet(Convert.ToDouble(sillUpdObj)));
                    }

                    if (desiredFacing != null || desiredHand != null)
                        b.Doc.Regenerate();
                    ApplyFacingAndHand(existingInst, desiredFacing, desiredHand);
                    if (existingInst.Host == null)
                        VerifyPointPlacementAndWarn(b, existingInst, loc, syncKey, "family_instance");
                    return new BimApplyItemResult { Element = existingInst, Action = "updated_in_place" };
                }

                b.Doc.Delete(existingInst.Id);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            FamilyInstance created;
            if (host != null && level != null)
                created = b.Doc.Create.NewFamilyInstance(loc, symbol, host, level, StructuralType.NonStructural);
            else if (host != null)
                created = b.Doc.Create.NewFamilyInstance(loc, symbol, host, StructuralType.NonStructural);
            else
                created = PlaceUnhostedFamilyInstance(b.Doc, loc, symbol, level);

            if (host == null && Math.Abs(rotDeg) > 1e-6)
            {
                var axis = Line.CreateBound(loc, loc + XYZ.BasisZ);
                ElementTransformUtils.RotateElement(b.Doc, created.Id, axis, rotDeg * Math.PI / 180.0);
            }

            if (el.TryGetValue("sill_height", out var sillNewObj) && sillNewObj != null)
            {
                var sillP = created.get_Parameter(BuiltInParameter.INSTANCE_SILL_HEIGHT_PARAM);
                if (sillP != null && !sillP.IsReadOnly)
                    sillP.Set(b.Ctx.ToFeet(Convert.ToDouble(sillNewObj)));
            }

            if (desiredFacing != null || desiredHand != null)
            {
                b.Doc.Regenerate();
                ApplyFacingAndHand(created, desiredFacing, desiredHand);
            }

            if (host == null)
                VerifyPointPlacementAndWarn(b, created, loc, syncKey, "family_instance");

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        /// <summary>
        /// Pure-managed Z computation for Revit's <c>NewFamilyInstance(XYZ, FamilySymbol, Level, StructuralType)</c>
        /// overload, which interprets <c>XYZ.Z</c> as an offset relative to <c>level.Elevation</c>.
        /// Subtracting <paramref name="levelElevationFt"/> keeps the placed instance at absolute IR Z
        /// across zero, positive, and negative level elevations.
        /// </summary>
        internal static double ComputeUnhostedPlacementZFt(double targetAbsZFt, double? levelElevationFt)
        {
            return levelElevationFt.HasValue
                ? (targetAbsZFt - levelElevationFt.Value)
                : targetAbsZFt;
        }

        /// <summary>
        /// Pure-managed placement accuracy evaluator (millimetres) for post-<c>Regenerate()</c> verification.
        /// </summary>
        internal static (bool ExceedsTolerance, double DistanceMm, double DxMm, double DyMm, double DzMm)
            EvaluatePointPlacementDeviationMm(
                (double X, double Y, double Z) expectedFt,
                (double X, double Y, double Z) actualFt,
                double toleranceMm = 0.5)
        {
            const double MmPerFoot = 304.8;
            double dx = (actualFt.X - expectedFt.X) * MmPerFoot;
            double dy = (actualFt.Y - expectedFt.Y) * MmPerFoot;
            double dz = (actualFt.Z - expectedFt.Z) * MmPerFoot;
            double dist = Math.Sqrt(dx * dx + dy * dy + dz * dz);
            return (dist > toleranceMm, dist, dx, dy, dz);
        }

        internal static FamilyInstance PlaceUnhostedFamilyInstance(
            Document doc,
            XYZ targetAbsLoc,
            FamilySymbol symbol,
            Level level)
        {
            FamilyInstance created;
            if (level != null)
            {
                double relZ = ComputeUnhostedPlacementZFt(targetAbsLoc.Z, level.Elevation);
                var placePt = new XYZ(targetAbsLoc.X, targetAbsLoc.Y, relZ);
                created = doc.Create.NewFamilyInstance(placePt, symbol, level, StructuralType.NonStructural);
            }
            else
            {
                created = doc.Create.NewFamilyInstance(targetAbsLoc, symbol, StructuralType.NonStructural);
            }

            // Reconcile templates whose placement treats Z differently (e.g. work-plane-based vs level-based)
            doc.Regenerate();
            ReconcileUnhostedZIfNeeded(doc, created, targetAbsLoc, level);
            return created;
        }

        internal static void AlignUnhostedFamilyInstanceLocation(
            Document doc,
            FamilyInstance inst,
            XYZ targetAbsLoc,
            Level level)
        {
            bool levelChanged = false;
            if (level != null)
            {
                var lvlParam = inst.get_Parameter(BuiltInParameter.FAMILY_LEVEL_PARAM)
                    ?? inst.get_Parameter(BuiltInParameter.SCHEDULE_LEVEL_PARAM);
                if (lvlParam != null && !lvlParam.IsReadOnly && inst.LevelId != level.Id)
                {
                    lvlParam.Set(level.Id);
                    levelChanged = true;
                }
            }

            if (levelChanged)
                doc.Regenerate();

            if (inst.Location is LocationPoint lp)
            {
                var delta = targetAbsLoc - lp.Point;
                if (delta.GetLength() > 1e-6)
                {
                    ElementTransformUtils.MoveElement(doc, inst.Id, delta);
                    doc.Regenerate();
                }
            }

            ReconcileUnhostedZIfNeeded(doc, inst, targetAbsLoc, level);
        }

        private static void ReconcileUnhostedZIfNeeded(
            Document doc,
            FamilyInstance inst,
            XYZ targetAbsLoc,
            Level level)
        {
            if (inst == null || !(inst.Location is LocationPoint lp))
                return;

            double dz = targetAbsLoc.Z - lp.Point.Z;
            if (Math.Abs(dz) <= 1e-4)
                return;

            if (level != null)
            {
                double targetRelZ = ComputeUnhostedPlacementZFt(targetAbsLoc.Z, level.Elevation);
                var elevParam = inst.get_Parameter(BuiltInParameter.INSTANCE_ELEVATION_PARAM)
                    ?? inst.get_Parameter(BuiltInParameter.INSTANCE_FREE_HOST_OFFSET_PARAM);
                if (elevParam != null && !elevParam.IsReadOnly)
                {
                    try
                    {
                        elevParam.Set(targetRelZ);
                        doc.Regenerate();
                        if (inst.Location is LocationPoint lpAfter && Math.Abs(targetAbsLoc.Z - lpAfter.Point.Z) <= 1e-4)
                            return;
                    }
                    catch { }
                }
            }

            if (inst.Location is LocationPoint lp2)
            {
                double remZ = targetAbsLoc.Z - lp2.Point.Z;
                if (Math.Abs(remZ) > 1e-4)
                {
                    try
                    {
                        ElementTransformUtils.MoveElement(doc, inst.Id, new XYZ(0.0, 0.0, remZ));
                    }
                    catch { }
                }
            }
        }

        internal static void VerifyPointPlacementAndWarn(
            BimBuildContext b,
            Element elem,
            XYZ expectedAbsLoc,
            string syncKey,
            string kindLabel,
            double toleranceMm = 0.5)
        {
            if (b == null || elem == null || expectedAbsLoc == null)
                return;

            b.Doc.Regenerate();
            if (!(elem.Location is LocationPoint lp))
                return;

            var actual = lp.Point;
            var (exceeds, distMm, dxMm, dyMm, dzMm) = EvaluatePointPlacementDeviationMm(
                (expectedAbsLoc.X, expectedAbsLoc.Y, expectedAbsLoc.Z),
                (actual.X, actual.Y, actual.Z),
                toleranceMm);

            if (exceeds)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "placement_verifier",
                    ["severity"] = "warning",
                    ["code"] = "PLACEMENT_DRIFT",
                    ["sync_key"] = syncKey,
                    ["kind"] = kindLabel,
                    ["delta_mm"] = Math.Round(distMm, 2),
                    ["dx_mm"] = Math.Round(dxMm, 2),
                    ["dy_mm"] = Math.Round(dyMm, 2),
                    ["dz_mm"] = Math.Round(dzMm, 2),
                    ["message"] = $"{kindLabel} '{syncKey}' (id={elem.Id.Value}) placed {distMm:F1}mm from IR target (dx={dxMm:+0.0;-0.0;0.0}mm, dy={dyMm:+0.0;-0.0;0.0}mm, dz={dzMm:+0.0;-0.0;0.0}mm)."
                });
            }
        }

        private static Reference ResolveHostFaceReference(HostObject hostObj, string faceRole)
        {
            if (hostObj == null) return null;
            try
            {
                if (hostObj is Wall)
                {
                    var side = string.Equals(faceRole, "interior", StringComparison.OrdinalIgnoreCase)
                        ? ShellLayerType.Interior
                        : ShellLayerType.Exterior;
                    var faces = HostObjectUtils.GetSideFaces(hostObj, side);
                    return (faces != null && faces.Count > 0) ? faces[0] : null;
                }
                else
                {
                    var faces = string.Equals(faceRole, "bottom", StringComparison.OrdinalIgnoreCase)
                        ? HostObjectUtils.GetBottomFaces(hostObj)
                        : HostObjectUtils.GetTopFaces(hostObj);
                    return (faces != null && faces.Count > 0) ? faces[0] : null;
                }
            }
            catch
            {
                return null;
            }
        }

        private static XYZ ComputeFaceHostReferenceDirection(HostObject hostObj, Reference faceRef, double rotDeg)
        {
            XYZ normal = XYZ.BasisZ;
            try
            {
                var geomObj = hostObj.GetGeometryObjectFromReference(faceRef);
                if (geomObj is PlanarFace pf)
                    normal = pf.FaceNormal.Normalize();
            }
            catch { }

            XYZ baseRef;
            if (Math.Abs(normal.Z) < 0.85)
            {
                // Vertical/wall face: horizontal tangent along the wall face (perpendicular to Z and normal)
                baseRef = XYZ.BasisZ.CrossProduct(normal);
                if (baseRef.GetLength() < 1e-6) baseRef = XYZ.BasisX;
                else baseRef = baseRef.Normalize();
            }
            else
            {
                // Horizontal/sloped slab or roof face: project X onto face plane
                baseRef = (XYZ.BasisX - normal * XYZ.BasisX.DotProduct(normal));
                if (baseRef.GetLength() < 1e-6) baseRef = XYZ.BasisY;
                else baseRef = baseRef.Normalize();
            }

            if (Math.Abs(rotDeg) > 1e-6)
            {
                var rot = Transform.CreateRotation(normal, rotDeg * Math.PI / 180.0);
                baseRef = rot.OfVector(baseRef).Normalize();
            }
            return baseRef;
        }

        private static XYZ ProjectPointOntoHostFace(HostObject hostObj, Reference faceRef, XYZ pt)
        {
            try
            {
                var geomObj = hostObj.GetGeometryObjectFromReference(faceRef);
                if (geomObj is Face face)
                {
                    var ir = face.Project(pt);
                    if (ir != null)
                        return ir.XYZPoint;
                }
            }
            catch { }
            return pt;
        }

        private static BimApplyItemResult UpsertDirectShape(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var catName = JsonCodec.GetString(el, "category", "OST_GenericModel");
            if (!Enum.TryParse<BuiltInCategory>(catName, true, out var bic))
                bic = BuiltInCategory.OST_GenericModel;

            var matId = ResolveMaterialId(b, JsonCodec.GetString(el, "material"), syncKey);
            var geom = GeometryConverter.BuildDirectShapeGeometry(b.Doc, el, b.Ctx, b.BaseDir, b.Warnings, out bool usedFallback, matId);
            var name = JsonCodec.GetString(el, "name") ?? JsonCodec.GetString(el, "sync_key", "BimmuxShape");

            DirectShape ds;
            string action;
            if (existing?.Element is DirectShape existingDs && existingDs.Category?.Id.Value == (long)bic)
            {
                ds = existingDs;
                ds.SetShape(geom);
                ds.Name = name;
                action = "updated_in_place";
            }
            else
            {
                bool recreated = false;
                if (existing?.Element != null)
                {
                    b.Doc.Delete(existing.Element.Id);
                    recreated = true;
                }
                ds = DirectShape.CreateElement(b.Doc, new ElementId(bic));
                ds.SetShape(geom);
                ds.Name = name;
                ds.ApplicationId = "archplusplus.bimmux";
                ds.ApplicationDataId = syncKey;
                action = recreated ? "recreated" : "created";
            }

            return new BimApplyItemResult { Element = ds, Action = action, UsedMeshFallback = usedFallback };
        }

        private sealed class BimmuxFamilyLoadOptions : IFamilyLoadOptions
        {
            private readonly bool _overwriteParameterValues;

            public BimmuxFamilyLoadOptions(bool overwriteParameterValues = false)
            {
                _overwriteParameterValues = overwriteParameterValues;
            }

            public bool OnFamilyFound(bool familyInUse, out bool overwriteParameterValues)
            {
                overwriteParameterValues = _overwriteParameterValues;
                return true;
            }

            public bool OnSharedFamilyFound(Family sharedFamily, bool familyInUse, out FamilySource source, out bool overwriteParameterValues)
            {
                source = _overwriteParameterValues ? FamilySource.Family : FamilySource.Project;
                overwriteParameterValues = _overwriteParameterValues;
                return true;
            }
        }

        private static BimApplyItemResult UpsertComponentFamily(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            string rawFamName = JsonCodec.GetString(el, "family_name") ?? JsonCodec.GetString(el, "name") ?? syncKey;
            string famName = SanitizeFamilyName(rawFamName);
            string requestedTypeName = JsonCodec.GetString(el, "type_name")?.Trim();
            string catName = JsonCodec.GetString(el, "category", "OST_GenericModel");
            string customTemplate = JsonCodec.GetString(el, "template_path", string.Empty);
            bool overwriteTypeParams = JsonCodec.GetBool(el, "overwrite_type_params", false);

            string rftPath = ResolveFamilyTemplatePath(customTemplate, b.Doc);
            if (string.IsNullOrEmpty(rftPath) || !File.Exists(rftPath))
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "component_family",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = "No metric Generic Model .rft family template found; falling back to DirectShape."
                });
                return UpsertDirectShape(b, el, existing);
            }

            string tempDir = Path.Combine(Path.GetTempPath(), "bimmux_rfa_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(tempDir);
            string rfaPath = Path.Combine(tempDir, famName + ".rfa");
            bool usedFallback = false;

            try
            {
                void BuildTempComponentRfa()
                {
                    var famDoc = b.Doc.Application.NewFamilyDocument(rftPath);
                    try
                    {
                        using (var ftx = new Transaction(famDoc, "bimmux: build component family"))
                        {
                            // Strict failure handler inside Family Editor: never auto-resolve errors by dropping constraints.
                            var famPrep = new BimmuxFailuresPreprocessor(autoResolveErrors: false);
                            var famOpts = ftx.GetFailureHandlingOptions();
                            famOpts.SetFailuresPreprocessor(famPrep);
                            famOpts.SetClearAfterRollback(true);
                            ftx.SetFailureHandlingOptions(famOpts);

                            ftx.Start();

                            if (Enum.TryParse<BuiltInCategory>(catName, true, out var bic) && bic != BuiltInCategory.OST_GenericModel)
                            {
                                try
                                {
                                    var targetCat = famDoc.Settings.Categories.get_Item(bic);
                                    if (targetCat != null && famDoc.OwnerFamily != null)
                                        famDoc.OwnerFamily.FamilyCategory = targetCat;
                                }
                                catch { }
                            }

                            if (!string.IsNullOrWhiteSpace(requestedTypeName) && famDoc.FamilyManager != null)
                            {
                                try
                                {
                                    bool typeExists = false;
                                    foreach (FamilyType ft in famDoc.FamilyManager.Types)
                                    {
                                        if (string.Equals(ft.Name, requestedTypeName, StringComparison.OrdinalIgnoreCase))
                                        {
                                            famDoc.FamilyManager.CurrentType = ft;
                                            typeExists = true;
                                            break;
                                        }
                                    }
                                    if (!typeExists)
                                        famDoc.FamilyManager.NewType(requestedTypeName);
                                }
                                catch { }
                            }

                            var localCtx = b.Ctx.CreateLocalZeroOrigin();
                            string matName = JsonCodec.GetString(el, "material");
                            ElementId famMatId = ResolveOrCreateFamilyMaterial(b, famDoc, matName, syncKey);

                            var geomObjs = GeometryConverter.BuildDirectShapeGeometry(famDoc, el, localCtx, b.BaseDir, b.Warnings, out usedFallback, famMatId);

                            var nonSolids = new List<GeometryObject>();
                            foreach (var g in geomObjs)
                            {
                                if (g is Solid solid && solid.Volume > 1e-9)
                                {
                                    var ffe = FreeFormElement.Create(famDoc, solid);
                                    if (ffe != null && famMatId != null && famMatId != ElementId.InvalidElementId)
                                    {
                                        var matParam = ffe.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
                                        if (matParam != null && !matParam.IsReadOnly)
                                            matParam.Set(famMatId);
                                    }
                                }
                                else if (g != null)
                                {
                                    nonSolids.Add(g);
                                }
                            }

                            if (nonSolids.Count > 0)
                            {
                                var ds = DirectShape.CreateElement(famDoc, new ElementId(BuiltInCategory.OST_GenericModel));
                                ds.SetShape(nonSolids);
                            }

                            ftx.Commit();
                            if (famPrep.CapturedWarnings.Count > 0)
                                b.Warnings.AddRange(famPrep.CapturedWarnings);
                        }

                        famDoc.SaveAs(rfaPath, new SaveAsOptions { OverwriteExistingFile = true });
                    }
                    finally
                    {
                        try { famDoc.Close(false); } catch { }
                    }
                }

                if (b.TxContext != null)
                    b.TxContext.RunOutsideTransaction(() => { BuildTempComponentRfa(); return true; });
                else
                    BuildTempComponentRfa();

                Family loadedFamily = null;
                b.Doc.LoadFamily(rfaPath, new BimmuxFamilyLoadOptions(overwriteTypeParams), out loadedFamily);
                if (loadedFamily == null)
                {
                    loadedFamily = new FilteredElementCollector(b.Doc)
                        .OfClass(typeof(Family))
                        .Cast<Family>()
                        .FirstOrDefault(f => string.Equals(f.Name, famName, StringComparison.OrdinalIgnoreCase));
                }

                if (loadedFamily == null)
                    throw new InvalidOperationException($"Failed loading generated component family '{famName}' from '{rfaPath}'.");

                // Refresh FamilySymbols cache immediately so later family_instances in this batch resolve it cleanly.
                b.RegisterFamilySymbols(loadedFamily);

                FamilySymbol symbol = null;
                var symIds = loadedFamily.GetFamilySymbolIds();
                if (!string.IsNullOrWhiteSpace(requestedTypeName))
                {
                    foreach (var sid in symIds)
                    {
                        if (b.Doc.GetElement(sid) is FamilySymbol cand &&
                            string.Equals(cand.Name, requestedTypeName, StringComparison.OrdinalIgnoreCase))
                        {
                            symbol = cand;
                            break;
                        }
                    }
                }
                if (symbol == null)
                {
                    var symId = symIds.FirstOrDefault();
                    symbol = symId != null ? b.Doc.GetElement(symId) as FamilySymbol : null;
                }
                if (symbol == null)
                    throw new InvalidOperationException($"Generated family '{famName}' contains no FamilySymbol.");

                if (!symbol.IsActive)
                {
                    symbol.Activate();
                    b.Doc.Regenerate();
                }

                XYZ loc = b.Ctx.OriginFeet;
                if (el.TryGetValue("location", out var locObj) && locObj is IList<object> locArr && locArr.Count == 3)
                    loc = b.Ctx.ToRevitXyz(locArr);

                var levelName = JsonCodec.GetString(el, "level");
                Level level = !string.IsNullOrEmpty(levelName) ? ResolveLevel(b, levelName, syncKey) : null;
                double rotDeg = GetDouble(el, "rotation_deg", 0.0);

                // Preserve existing FamilyInstance in-place whenever possible so 2D tags, dimensions,
                // ElementId and UniqueId survive geometry updates.
                if (existing?.Element is FamilyInstance existingInst && existingInst.IsValidObject)
                {
                    if (existingInst.GetTypeId() != symbol.Id)
                        existingInst.ChangeTypeId(symbol.Id);

                    AlignUnhostedFamilyInstanceLocation(b.Doc, existingInst, loc, level);

                    if (existingInst.Location is LocationPoint lpComp)
                    {
                        double targetRad = rotDeg * Math.PI / 180.0;
                        if (SyncEngine.TryExtractFamilyInstanceRotationRad(existingInst, lpComp, out double currentRad, out _))
                        {
                            double deltaRad = NormalizeAngleRad(targetRad - currentRad);
                            if (Math.Abs(deltaRad) > 1e-6)
                            {
                                var curPt = (existingInst.Location as LocationPoint)?.Point ?? loc;
                                var axis = Line.CreateBound(curPt, curPt + XYZ.BasisZ);
                                ElementTransformUtils.RotateElement(b.Doc, existingInst.Id, axis, deltaRad);
                            }
                        }
                    }

                    VerifyPointPlacementAndWarn(b, existingInst, loc, syncKey, "component_family");

                    return new BimApplyItemResult
                    {
                        Element = existingInst,
                        Action = "updated_in_place",
                        UsedMeshFallback = usedFallback
                    };
                }

                bool recreated = false;
                if (existing?.Element != null && existing.Element.IsValidObject)
                {
                    b.Doc.Delete(existing.Element.Id);
                    recreated = true;
                }

                FamilyInstance created = PlaceUnhostedFamilyInstance(b.Doc, loc, symbol, level);

                if (Math.Abs(rotDeg) > 1e-6)
                {
                    var axis = Line.CreateBound(loc, loc + XYZ.BasisZ);
                    ElementTransformUtils.RotateElement(b.Doc, created.Id, axis, rotDeg * Math.PI / 180.0);
                }

                VerifyPointPlacementAndWarn(b, created, loc, syncKey, "component_family");

                return new BimApplyItemResult
                {
                    Element = created,
                    Action = recreated ? "recreated" : "created",
                    UsedMeshFallback = usedFallback
                };
            }
            finally
            {
                try { Directory.Delete(tempDir, recursive: true); } catch { }
            }
        }

        private static ElementId ResolveOrCreateFamilyMaterial(BimBuildContext b, Document famDoc, string matName, string syncKey)
        {
            if (famDoc == null || string.IsNullOrWhiteSpace(matName))
                return ElementId.InvalidElementId;

            string trimmed = matName.Trim();
            var existing = new FilteredElementCollector(famDoc)
                .OfClass(typeof(Material))
                .Cast<Material>()
                .FirstOrDefault(m => string.Equals(m.Name, trimmed, StringComparison.OrdinalIgnoreCase));
            if (existing != null)
                return existing.Id;

            try
            {
                var createdId = Material.Create(famDoc, trimmed);
                if (createdId != null && createdId != ElementId.InvalidElementId)
                {
                    var famMat = famDoc.GetElement(createdId) as Material;
                    if (famMat != null)
                    {
                        if (b.MaterialsByName.TryGetValue(trimmed, out var hostMat))
                        {
                            try
                            {
                                if (hostMat.Color != null && hostMat.Color.IsValid)
                                    famMat.Color = hostMat.Color;
                                famMat.Transparency = hostMat.Transparency;
                            }
                            catch { }
                        }
                        else if (b.IrMaterialDefs.TryGetValue(trimmed, out var irMat))
                        {
                            try
                            {
                                if (irMat.TryGetValue("color_rgb", out var rgbObj) && rgbObj is IList<object> rgb && rgb.Count == 3)
                                    famMat.Color = new Color(Convert.ToByte(rgb[0]), Convert.ToByte(rgb[1]), Convert.ToByte(rgb[2]));
                                if (irMat.TryGetValue("transparency", out var trObj) && trObj != null)
                                    famMat.Transparency = Math.Max(0, Math.Min(100, Convert.ToInt32(trObj)));
                            }
                            catch { }
                        }
                    }
                }
                return createdId ?? ElementId.InvalidElementId;
            }
            catch (Exception ex)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "material_resolver",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Failed creating material '{trimmed}' in family document: {ex.Message}"
                });
                return ElementId.InvalidElementId;
            }
        }

        /// <summary>
        /// Sanitizes a Revit family name by removing only characters forbidden by Revit
        /// (<c>\ : { } [ ] | ; &lt; &gt; ? ` ~</c>, <c>/</c>, <c>"</c>, <c>*</c> and control chars),
        /// preserving valid GOST/ADSK punctuation such as <c>(</c>, <c>)</c>, <c>.</c>, <c>,</c>, <c>-</c>.
        /// </summary>
        internal static string SanitizeFamilyName(string raw)
        {
            if (string.IsNullOrWhiteSpace(raw)) return "Bimmux_Component";
            const string forbidden = "\\/:{}[]|;<>?`~\"*";
            var chars = raw.Select(c => (char.IsControl(c) || forbidden.IndexOf(c) >= 0) ? '_' : c).ToArray();
            var s = new string(chars).Trim('_', ' ', '.');
            return string.IsNullOrEmpty(s) ? "Bimmux_Component" : (s.Length > 128 ? s.Substring(0, 128).TrimEnd(' ', '.') : s);
        }

        private static XYZ TryReadDirectionVector(CoordContext ctx, Dictionary<string, object> dict, string key)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || !(val is IList<object> list) || list.Count != 3)
                return null;
            try
            {
                var vec = ctx.ToRevitVector(list);
                return vec.GetLength() > 1e-6 ? vec : null;
            }
            catch
            {
                return null;
            }
        }

        private static void ApplyFacingAndHand(FamilyInstance inst, XYZ desiredFacing, XYZ desiredHand)
        {
            if (inst == null) return;

            if (desiredFacing != null && inst.CanFlipFacing)
            {
                try
                {
                    var curFacing = inst.FacingOrientation;
                    if (curFacing != null && curFacing.GetLength() > 1e-6 && curFacing.DotProduct(desiredFacing) < 0.0)
                        inst.flipFacing();
                }
                catch { }
            }

            if (desiredHand != null && inst.CanFlipHand)
            {
                try
                {
                    var curHand = inst.HandOrientation;
                    if (curHand != null && curHand.GetLength() > 1e-6 && curHand.DotProduct(desiredHand) < 0.0)
                        inst.flipHand();
                }
                catch { }
            }
        }

        private static double NormalizeAngleRad(double rad)
        {
            double twoPi = 2.0 * Math.PI;
            double a = rad % twoPi;
            if (a > Math.PI) a -= twoPi;
            if (a <= -Math.PI) a += twoPi;
            return a;
        }
    }
}
