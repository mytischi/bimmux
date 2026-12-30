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
        /// <summary>
        /// Column type of the document when it has the requested one; otherwise an own type with the section of the IR
        /// column. A foreign type is the last resort. Without <c>--fallback-types</c> a named type is only looked up.
        /// </summary>
        private static FamilySymbol ResolveColumnSymbol(
            BimBuildContext b,
            Dictionary<string, object> el,
            bool structural,
            (double WidthMm, double DepthMm)? sectionMm,
            bool round,
            string syncKey)
        {
            var familyName = JsonCodec.GetString(el, "family_name");
            var typeName = JsonCodec.GetString(el, "type_name");
            bool unnamed = string.IsNullOrEmpty(familyName) && string.IsNullOrEmpty(typeName);
            var category = structural ? BuiltInCategory.OST_StructuralColumns : BuiltInCategory.OST_Columns;
            var altCategory = structural ? BuiltInCategory.OST_Columns : BuiltInCategory.OST_StructuralColumns;

            if (sectionMm.HasValue)
            {
                var pairs = b.FamilySymbols
                    .Where(s => s != null && s.IsValidObject && s.Category != null &&
                        (s.Category.Id.Value == (long)category || s.Category.Id.Value == (long)altCategory) &&
                        !IsOwnColumnFamily(s.FamilyName))
                    .Select(s => (s.FamilyName, s.Name))
                    .ToList();
                if (unnamed || ResolveSymbolMatchIndex(pairs, familyName, typeName, false, out _) < 0)
                {
                    var own = EnsureOwnColumnSymbol(
                        b, typeName, structural, round, sectionMm.Value.WidthMm, sectionMm.Value.DepthMm, syncKey,
                        create: b.FallbackTypes || unnamed);
                    if (own != null)
                        return own;
                }
            }

            var symbol = ResolveFamilySymbol(b, familyName, typeName, category, syncKey, altCategory);
            bool ownFamily = IsOwnColumnFamily(symbol.FamilyName);
            if (sectionMm.HasValue && (ownFamily || round))
            {
                bool otherShape = ownFamily && IsOwnRoundColumnFamily(symbol.FamilyName) != round;
                bool otherSize = ownFamily && !OwnColumnHasSection(symbol, sectionMm.Value.WidthMm, sectionMm.Value.DepthMm);
                bool borrowed = !ownFamily && !string.Equals(symbol.Name, typeName, StringComparison.OrdinalIgnoreCase);
                if (otherShape || otherSize || borrowed)
                    AddOwnTypeWarning(b, syncKey,
                        $"Column needs a {(round ? "round" : "rectangular")} section " +
                        $"{FormatSizeMm(sectionMm.Value.WidthMm)}x{FormatSizeMm(sectionMm.Value.DepthMm)} mm, but got type " +
                        $"'{symbol.FamilyName}: {symbol.Name}'." +
                        (b.FallbackTypes ? string.Empty : " Pass --fallback-types to build the exact type."));
            }
            return symbol;
        }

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

            var expectedSectionMm = ResolveColumnExpectedSectionMm(el, b.Ctx.ToFeet(1.0) * 304.8);
            bool round = IsRoundColumn(el);
            if (round && expectedSectionMm.HasValue)
                expectedSectionMm = (expectedSectionMm.Value.WidthMm, expectedSectionMm.Value.WidthMm);
            var symbol = ResolveColumnSymbol(b, el, structural || isSlanted, expectedSectionMm, round, syncKey);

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
                        WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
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

                RoomBoundingHelper.TryApplyToElement(col, el);

                return new BimApplyItemResult { Element = col, Action = action };
            }

            // Vertical column path
            double? rawExplicitBaseOff = TryGetOptionalDouble(el, "base_offset");
            double? explicitBaseOffFt = rawExplicitBaseOff.HasValue ? (double?)b.Ctx.ToFeet(rawExplicitBaseOff.Value) : null;
            double targetBaseOffFt = ComputeVerticalColumnBaseOffsetFt(basePt.Z, level.ProjectElevation, explicitBaseOffFt);

            if (existing?.Element is FamilyInstance existingCol && existingCol.Location is LocationPoint)
            {
                col = existingCol;
                if (col.GetTypeId() != symbol.Id)
                    col.ChangeTypeId(symbol.Id);

                ApplyVerticalColumnLevels(b.Doc, col, level, targetBaseOffFt, topLevel, topOffsetFt, heightFt);
                b.Doc.Regenerate();

                var curPt = (col.Location as LocationPoint)?.Point ?? basePt;
                var deltaXy = new XYZ(basePt.X - curPt.X, basePt.Y - curPt.Y, 0.0);
                if (deltaXy.GetLength() > 1e-6)
                {
                    ElementTransformUtils.MoveElement(b.Doc, col.Id, deltaXy);
                    b.Doc.Regenerate();
                }

                double sectionOffsetDeg = ComputeColumnOrientationCorrectionForInstance(col, expectedSectionMm);
                double targetRad = (rotDeg + sectionOffsetDeg) * Math.PI / 180.0;
                if (col.Location is LocationPoint lpAfterMove &&
                    SyncEngine.TryExtractFamilyInstanceRotationRad(col, lpAfterMove, out double currentRad, out _))
                {
                    double deltaRad = NormalizeAngleRad(targetRad - currentRad);
                    if (Math.Abs(deltaRad) > 1e-6)
                    {
                        var axis = Line.CreateBound(
                            new XYZ(basePt.X, basePt.Y, 0.0),
                            new XYZ(basePt.X, basePt.Y, 1.0));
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
                    WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                    b.Doc.Delete(existing.Element.Id);
                    recreated = true;
                }

                col = b.Doc.Create.NewFamilyInstance(
                    new XYZ(basePt.X, basePt.Y, level.ProjectElevation),
                    symbol,
                    level,
                    structural ? StructuralType.Column : StructuralType.NonStructural);

                ApplyVerticalColumnLevels(b.Doc, col, level, targetBaseOffFt, topLevel, topOffsetFt, heightFt);
                // Regenerate BEFORE reading LocationPoint / local geometry / rotating so Revit finalizes placement.
                b.Doc.Regenerate();

                // Verify XY landed on basePt before rotating around basePt
                if (col.Location is LocationPoint lpNew)
                {
                    var deltaXy = new XYZ(basePt.X - lpNew.Point.X, basePt.Y - lpNew.Point.Y, 0.0);
                    if (deltaXy.GetLength() > 1e-6)
                    {
                        ElementTransformUtils.MoveElement(b.Doc, col.Id, deltaXy);
                        b.Doc.Regenerate();
                    }
                }

                double sectionOffsetDeg = ComputeColumnOrientationCorrectionForInstance(col, expectedSectionMm);
                double targetRad = (rotDeg + sectionOffsetDeg) * Math.PI / 180.0;
                double currentRad = 0.0;
                if (col.Location is LocationPoint lpRot)
                    SyncEngine.TryExtractFamilyInstanceRotationRad(col, lpRot, out currentRad, out _);

                double deltaRad = NormalizeAngleRad(targetRad - currentRad);
                if (Math.Abs(deltaRad) > 1e-6)
                {
                    // Always rotate around vertical axis through target basePt (never unregenerated (0,0,0)).
                    var axis = Line.CreateBound(
                        new XYZ(basePt.X, basePt.Y, 0.0),
                        new XYZ(basePt.X, basePt.Y, 1.0));
                    ElementTransformUtils.RotateElement(b.Doc, col.Id, axis, deltaRad);
                }
                action = recreated ? "recreated" : "created";
            }

            RoomBoundingHelper.TryApplyToElement(col, el);

            VerifyVerticalColumnPlacementAndWarn(
                b,
                col,
                basePt,
                level,
                targetBaseOffFt,
                topLevel,
                topOffsetFt,
                heightFt,
                rotDeg,
                expectedSectionMm,
                syncKey);

            return new BimApplyItemResult { Element = col, Action = action };
        }

        /// <summary>
        /// Pure-managed base offset calculation for vertical columns.
        /// Prefers <c>basePtZFt - baseLevelElevFt</c> (which already reflects BIMCraft/pulled Z),
        /// falling back to explicit <c>base_offset</c> when <c>base_point.Z == level.ProjectElevation</c>.
        /// </summary>
        internal static double ComputeVerticalColumnBaseOffsetFt(
            double basePtZFt,
            double baseLevelElevFt,
            double? explicitBaseOffsetFt)
        {
            double fromPoint = basePtZFt - baseLevelElevFt;
            if (explicitBaseOffsetFt.HasValue && Math.Abs(fromPoint) < 1e-5)
                return explicitBaseOffsetFt.Value;
            return fromPoint;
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

        /// <summary>
        /// Extracts expected column section (width along X at 0°, depth along Y at 0°) in mm
        /// matching BIMCraft and <c>bimmux-geom</c> (<c>resolve_column_dims_mm</c>).
        /// </summary>
        internal static (double WidthMm, double DepthMm)? ResolveColumnExpectedSectionMm(
            Dictionary<string, object> el,
            double docUnitToMm = 1.0)
        {
            if (el == null)
                return null;

            double? w = TryGetOptionalDouble(el, "width_mm");
            double? d = TryGetOptionalDouble(el, "depth_mm");

            if (!w.HasValue && TryGetOptionalDouble(el, "width") is double rawW && rawW > 0.0)
                w = rawW * docUnitToMm;
            if (!d.HasValue && TryGetOptionalDouble(el, "depth") is double rawD && rawD > 0.0)
                d = rawD * docUnitToMm;

            if ((!w.HasValue || !d.HasValue) &&
                el.TryGetValue("parameters", out var pObj) && pObj is Dictionary<string, object> pMap)
            {
                if (!w.HasValue)
                    w = TryReadSectionDimFromDict(pMap, new[] { "width_mm", "width", "b", "ширина" }, docUnitToMm);
                if (!d.HasValue)
                    d = TryReadSectionDimFromDict(pMap, new[] { "depth_mm", "depth", "h", "глубина", "толщина" }, docUnitToMm);
            }

            if (w.HasValue && d.HasValue && w.Value > 10.0 && d.Value > 10.0)
                return (w.Value, d.Value);

            string typeName = JsonCodec.GetString(el, "type_name");
            var parsed = TryParseRectSectionFromNameMm(typeName);
            if (parsed.HasValue)
                return (w ?? parsed.Value.WidthMm, d ?? parsed.Value.DepthMm);

            return null;
        }

        private static double? TryReadSectionDimFromDict(Dictionary<string, object> dict, string[] keys, double docUnitToMm)
        {
            foreach (var kv in dict)
            {
                foreach (var k in keys)
                {
                    if (!string.Equals(kv.Key, k, StringComparison.OrdinalIgnoreCase))
                        continue;
                    if (kv.Value == null)
                        continue;
                    if (kv.Value is Dictionary<string, object> vd && vd.TryGetValue("value", out var iv) && iv != null)
                    {
                        if (double.TryParse(Convert.ToString(iv, System.Globalization.CultureInfo.InvariantCulture), System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out double dv) && dv > 0)
                        {
                            string u = (JsonCodec.GetString(vd, "unit") ?? string.Empty).Trim().ToLowerInvariant();
                            double factor = u == "m" ? 1000.0 : (u == "cm" ? 10.0 : 1.0);
                            return dv * factor;
                        }
                    }
                    else if (double.TryParse(Convert.ToString(kv.Value, System.Globalization.CultureInfo.InvariantCulture), System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out double dv) && dv > 0)
                    {
                        return k.EndsWith("_mm", StringComparison.OrdinalIgnoreCase) ? dv : dv * docUnitToMm;
                    }
                }
            }
            return null;
        }

        internal static (double WidthMm, double DepthMm)? TryParseRectSectionFromNameMm(string name)
        {
            if (string.IsNullOrWhiteSpace(name))
                return null;
            var m = System.Text.RegularExpressions.Regex.Match(
                name,
                @"(?<![A-Za-z0-9])(\d+(?:\.\d+)?)\s*[xX×хХ]\s*(\d+(?:\.\d+)?)(?![A-Za-z0-9])");
            if (!m.Success)
                return null;
            if (double.TryParse(m.Groups[1].Value, System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out double a) &&
                double.TryParse(m.Groups[2].Value, System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out double b) &&
                a >= 20.0 && a <= 5000.0 && b >= 20.0 && b <= 5000.0)
            {
                return (a, b);
            }
            return null;
        }

        /// <summary>
        /// Pure-managed orientation alignment for rectangular column families whose local X/Y axes
        /// are transposed relative to the IR convention (IR: width along X, depth along Y at 0°).
        /// Returns 90.0° when the family's unrotated local extents are swapped relative to IR (W, D),
        /// else 0.0°. Square/round columns always return 0.0°.
        /// </summary>
        internal static double ComputeColumnSectionOrientationOffsetDeg(
            double expectedWidthMm,
            double expectedDepthMm,
            double familyLocalXMm,
            double familyLocalYMm)
        {
            if (expectedWidthMm <= 10.0 || expectedDepthMm <= 10.0 || familyLocalXMm <= 10.0 || familyLocalYMm <= 10.0)
                return 0.0;
            if (Math.Abs(expectedWidthMm - expectedDepthMm) <= 5.0 || Math.Abs(familyLocalXMm - familyLocalYMm) <= 5.0)
                return 0.0;

            double errAligned = Math.Abs(familyLocalXMm - expectedWidthMm) + Math.Abs(familyLocalYMm - expectedDepthMm);
            double errTransposed = Math.Abs(familyLocalXMm - expectedDepthMm) + Math.Abs(familyLocalYMm - expectedWidthMm);
            if (errTransposed + 5.0 < errAligned && errTransposed <= 20.0)
                return 90.0;
            return 0.0;
        }

        internal static (double SpanXMm, double SpanYMm) ComputeRotatedRectPlanExtentsMm(
            double widthMm,
            double depthMm,
            double rotDeg)
        {
            double rad = rotDeg * Math.PI / 180.0;
            double c = Math.Abs(Math.Cos(rad));
            double s = Math.Abs(Math.Sin(rad));
            return (widthMm * c + depthMm * s, widthMm * s + depthMm * c);
        }

        internal static (bool ExceedsTolerance, double XyDriftMm, double BaseZDriftMm, double TopZDriftMm, double PlanSpanDriftMm)
            EvaluateColumnPlacementDeviationMm(
                (double X, double Y, double BaseZ, double? TopZ) expectedFt,
                (double X, double Y, double BaseZ, double? TopZ) actualFt,
                (double SpanXMm, double SpanYMm)? expectedPlanSpanMm = null,
                (double SpanXMm, double SpanYMm)? actualPlanSpanMm = null,
                double posTolMm = 0.5,
                double spanTolMm = 2.0)
        {
            const double MmPerFoot = 304.8;
            double dx = (actualFt.X - expectedFt.X) * MmPerFoot;
            double dy = (actualFt.Y - expectedFt.Y) * MmPerFoot;
            double xyDrift = Math.Sqrt(dx * dx + dy * dy);
            double baseZDrift = Math.Abs(actualFt.BaseZ - expectedFt.BaseZ) * MmPerFoot;
            double topZDrift = (expectedFt.TopZ.HasValue && actualFt.TopZ.HasValue)
                ? Math.Abs(actualFt.TopZ.Value - expectedFt.TopZ.Value) * MmPerFoot
                : 0.0;
            double planSpanDrift = (expectedPlanSpanMm.HasValue && actualPlanSpanMm.HasValue)
                ? Math.Max(
                    Math.Abs(actualPlanSpanMm.Value.SpanXMm - expectedPlanSpanMm.Value.SpanXMm),
                    Math.Abs(actualPlanSpanMm.Value.SpanYMm - expectedPlanSpanMm.Value.SpanYMm))
                : 0.0;

            bool exceeds = xyDrift > posTolMm || baseZDrift > posTolMm || topZDrift > posTolMm || planSpanDrift > spanTolMm;
            return (exceeds, xyDrift, baseZDrift, topZDrift, planSpanDrift);
        }

        private static (double LocalXMm, double LocalYMm)? GetColumnLocalSectionExtentsMm(FamilyInstance col)
        {
            if (col == null)
                return null;
            const double MmPerFoot = 304.8;
            try
            {
                var opts = new Options { ComputeReferences = false, IncludeNonVisibleObjects = false };
                var geom = col.GetOriginalGeometry(opts);
                if (geom != null)
                {
                    double minX = double.PositiveInfinity, maxX = double.NegativeInfinity;
                    double minY = double.PositiveInfinity, maxY = double.NegativeInfinity;
                    foreach (GeometryObject obj in geom)
                    {
                        if (obj is Solid solid && solid.Volume > 1e-9)
                        {
                            foreach (Edge e in solid.Edges)
                            {
                                foreach (var pt in e.Tessellate())
                                {
                                    if (pt.X < minX) minX = pt.X;
                                    if (pt.X > maxX) maxX = pt.X;
                                    if (pt.Y < minY) minY = pt.Y;
                                    if (pt.Y > maxY) maxY = pt.Y;
                                }
                            }
                        }
                    }
                    if (maxX > minX && maxY > minY)
                        return ((maxX - minX) * MmPerFoot, (maxY - minY) * MmPerFoot);
                }
            }
            catch { }

            try
            {
                var bb = col.get_BoundingBox(null);
                if (bb != null)
                {
                    double sx = (bb.Max.X - bb.Min.X) * MmPerFoot;
                    double sy = (bb.Max.Y - bb.Min.Y) * MmPerFoot;
                    if (sx > 10.0 && sy > 10.0)
                        return (sx, sy);
                }
            }
            catch { }

            return null;
        }

        private static double ComputeColumnOrientationCorrectionForInstance(
            FamilyInstance col,
            (double WidthMm, double DepthMm)? expectedSectionMm)
        {
            if (!expectedSectionMm.HasValue)
                return 0.0;
            var localExt = GetColumnLocalSectionExtentsMm(col);
            if (!localExt.HasValue)
                return 0.0;
            return ComputeColumnSectionOrientationOffsetDeg(
                expectedSectionMm.Value.WidthMm,
                expectedSectionMm.Value.DepthMm,
                localExt.Value.LocalXMm,
                localExt.Value.LocalYMm);
        }

        private static void VerifyVerticalColumnPlacementAndWarn(
            BimBuildContext b,
            FamilyInstance col,
            XYZ expectedBasePt,
            Level baseLevel,
            double targetBaseOffFt,
            Level topLevel,
            double topOffsetFt,
            double? heightFt,
            double rotDeg,
            (double WidthMm, double DepthMm)? expectedSectionMm,
            string syncKey)
        {
            if (b == null || col == null)
                return;

            b.Doc.Regenerate();

            var actualPt = (col.Location as LocationPoint)?.Point;
            if (actualPt == null)
                return;

            double expectedBaseZ = baseLevel.ProjectElevation + targetBaseOffFt;
            double actualBaseZ = actualPt.Z;
            var baseLvlParam = col.get_Parameter(BuiltInParameter.FAMILY_BASE_LEVEL_PARAM);
            var baseOffParam = col.get_Parameter(BuiltInParameter.FAMILY_BASE_LEVEL_OFFSET_PARAM);
            if (baseLvlParam != null && baseOffParam != null)
            {
                var bId = baseLvlParam.AsElementId();
                var bLvl = (bId != null && bId != ElementId.InvalidElementId) ? b.Doc.GetElement(bId) as Level : null;
                if (bLvl != null)
                    actualBaseZ = bLvl.ProjectElevation + baseOffParam.AsDouble();
            }

            var (hasTopTarget, targetTopOffFt) = ComputeVerticalColumnTopTarget(topLevel != null, targetBaseOffFt, topOffsetFt, heightFt);
            double? expectedTopZ = hasTopTarget ? (double?)((topLevel ?? baseLevel).ProjectElevation + targetTopOffFt) : null;
            double? actualTopZ = null;
            var topLvlParam = col.get_Parameter(BuiltInParameter.FAMILY_TOP_LEVEL_PARAM);
            var topOffParam = col.get_Parameter(BuiltInParameter.FAMILY_TOP_LEVEL_OFFSET_PARAM);
            if (topLvlParam != null && topOffParam != null)
            {
                var tId = topLvlParam.AsElementId();
                var tLvl = (tId != null && tId != ElementId.InvalidElementId) ? b.Doc.GetElement(tId) as Level : null;
                if (tLvl != null)
                    actualTopZ = tLvl.ProjectElevation + topOffParam.AsDouble();
            }

            (double SpanXMm, double SpanYMm)? expPlanSpan = null;
            (double SpanXMm, double SpanYMm)? actPlanSpan = null;
            if (expectedSectionMm.HasValue)
            {
                expPlanSpan = ComputeRotatedRectPlanExtentsMm(expectedSectionMm.Value.WidthMm, expectedSectionMm.Value.DepthMm, rotDeg);
                try
                {
                    var bb = col.get_BoundingBox(null);
                    if (bb != null)
                        actPlanSpan = ((bb.Max.X - bb.Min.X) * 304.8, (bb.Max.Y - bb.Min.Y) * 304.8);
                }
                catch { }
            }

            var (exceeds, xyDrift, baseZDrift, topZDrift, spanDrift) = EvaluateColumnPlacementDeviationMm(
                (expectedBasePt.X, expectedBasePt.Y, expectedBaseZ, expectedTopZ),
                (actualPt.X, actualPt.Y, actualBaseZ, actualTopZ),
                expPlanSpan,
                actPlanSpan);

            if (exceeds)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "placement_verifier",
                    ["severity"] = "warning",
                    ["code"] = "COLUMN_PLACEMENT_DRIFT",
                    ["sync_key"] = syncKey,
                    ["xy_drift_mm"] = Math.Round(xyDrift, 2),
                    ["base_z_drift_mm"] = Math.Round(baseZDrift, 2),
                    ["top_z_drift_mm"] = Math.Round(topZDrift, 2),
                    ["plan_span_drift_mm"] = Math.Round(spanDrift, 2),
                    ["message"] = $"Column '{syncKey}' (id={col.Id.Value}) deviates from IR target (xy={xyDrift:F1}mm, base_z={baseZDrift:F1}mm, top_z={topZDrift:F1}mm, plan_span={spanDrift:F1}mm)."
                });
            }
        }

        private static void ApplyVerticalColumnLevels(
            Document doc,
            FamilyInstance col,
            Level baseLevel,
            double targetBaseOffFt,
            Level topLevel,
            double topOffsetFt,
            double? heightFt)
        {
            var baseLvlParam = col.get_Parameter(BuiltInParameter.FAMILY_BASE_LEVEL_PARAM);
            var baseOffParam = col.get_Parameter(BuiltInParameter.FAMILY_BASE_LEVEL_OFFSET_PARAM);
            var topLvlParam = col.get_Parameter(BuiltInParameter.FAMILY_TOP_LEVEL_PARAM);
            var topOffParam = col.get_Parameter(BuiltInParameter.FAMILY_TOP_LEVEL_OFFSET_PARAM);

            var (hasTopTarget, targetTopOff) = ComputeVerticalColumnTopTarget(topLevel != null, targetBaseOffFt, topOffsetFt, heightFt);
            Level targetTopLvl = topLevel ?? baseLevel;

            double curTopZ = double.MaxValue;
            if (topLvlParam != null)
            {
                var curTopId = topLvlParam.AsElementId();
                var curTopLvl = (curTopId != null && curTopId != ElementId.InvalidElementId) ? doc.GetElement(curTopId) as Level : null;
                if (curTopLvl != null)
                    curTopZ = curTopLvl.ProjectElevation + (topOffParam?.AsDouble() ?? 0.0);
            }

            double targetBaseZ = baseLevel.ProjectElevation + targetBaseOffFt;

            void SetBase()
            {
                if (baseLvlParam != null && !baseLvlParam.IsReadOnly && baseOffParam != null && !baseOffParam.IsReadOnly)
                {
                    double curOff = baseOffParam.AsDouble();
                    if (targetBaseOffFt < curOff)
                    {
                        baseOffParam.Set(targetBaseOffFt);
                        if (baseLvlParam.AsElementId() != baseLevel.Id)
                            baseLvlParam.Set(baseLevel.Id);
                    }
                    else
                    {
                        if (baseLvlParam.AsElementId() != baseLevel.Id)
                            baseLvlParam.Set(baseLevel.Id);
                        baseOffParam.Set(targetBaseOffFt);
                    }
                }
                else
                {
                    if (baseLvlParam != null && !baseLvlParam.IsReadOnly && baseLvlParam.AsElementId() != baseLevel.Id)
                        baseLvlParam.Set(baseLevel.Id);
                    if (baseOffParam != null && !baseOffParam.IsReadOnly)
                        baseOffParam.Set(targetBaseOffFt);
                }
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
            string famName = JsonCodec.GetString(el, "family_name");
            if (NativeFamilyPolicyHelper.IsBlockedFamilyReference(famRef, famName, b.BlockedFamilyRefs, b.BlockedFamilyNames, out string blockedName))
                throw NativeFamilyPolicyHelper.BuildBlockedFamilyCollisionException(syncKey, blockedName);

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
                    famName,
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
            bool mirrored = JsonCodec.GetBool(el, "mirrored", false);
            XYZ desiredFacing = TryReadDirectionVector(b.Ctx, el, "facing");
            XYZ desiredHand = TryReadDirectionVector(b.Ctx, el, "hand");
            // ARC-248: For hosted openings with an explicit `mirrored` flag and `facing` but no
            // explicit `hand` vector, derive right-handed (`mirrored == false`) or left-handed
            // (`mirrored == true`) hand so Revit mirrors ONLY when `mirrored == true`.
            if (host != null && desiredFacing != null && desiredHand == null && el.ContainsKey("mirrored"))
            {
                var (hx, hy, hz) = ComputeHostedHandFromFacing(desiredFacing.X, desiredFacing.Y, mirrored);
                var derived = new XYZ(hx, hy, hz);
                if (derived.GetLength() > 1e-6)
                    desiredHand = derived;
            }

            // Curtain wall door/window: fills a cell of the host's grid instead of cutting a hole at a point
            if (JsonCodec.FindObject(el, "cell") != null)
                return UpsertCurtainInsert(b, el, existing, symbol, host, desiredFacing, desiredHand, syncKey);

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
                        WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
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
                        bool curMirrored = existingInst.Mirrored;
                        var curXf = existingInst.GetTransform();
                        double currentRad;
                        if (curXf != null &&
                            TryExtractUnhostedInstanceRotationRad(
                                curXf.BasisX.X, curXf.BasisX.Y,
                                curXf.BasisY.X, curXf.BasisY.Y,
                                curMirrored,
                                out double xfRad))
                        {
                            currentRad = xfRad;
                        }
                        else if (existingInst.Location is LocationPoint lpRot &&
                            SyncEngine.TryExtractFamilyInstanceRotationRad(existingInst, lpRot, out double lpRad, out _))
                        {
                            currentRad = lpRad;
                        }
                        else
                        {
                            currentRad = 0.0;
                        }

                        var curPt = (existingInst.Location as LocationPoint)?.Point ?? loc;
                        if (curMirrored != mirrored)
                        {
                            var mirrorNormal = ComputeUnhostedMirrorPlaneNormal(currentRad * 180.0 / Math.PI);
                            existingInst = MirrorUnhostedFamilyInstanceInPlace(
                                b, existingInst, curPt, mirrorNormal, syncKey);
                        }

                        double deltaRad = NormalizeAngleRad(targetRad - currentRad);
                        if (Math.Abs(deltaRad) > 1e-6)
                        {
                            var rotPt = (existingInst.Location as LocationPoint)?.Point ?? loc;
                            var axis = Line.CreateBound(rotPt, rotPt + XYZ.BasisZ);
                            ElementTransformUtils.RotateElement(b.Doc, existingInst.Id, axis, deltaRad);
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

                WarnIfHostedAnnotationsWillBeLost(b, existingInst, syncKey);
                b.Doc.Delete(existingInst.Id);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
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

            if (host == null && mirrored)
            {
                var mirrorNormal = ComputeUnhostedMirrorPlaneNormal(rotDeg);
                created = MirrorUnhostedFamilyInstanceInPlace(b, created, loc, mirrorNormal, syncKey);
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
        /// overload, which interprets <c>XYZ.Z</c> as an offset relative to <c>level.ProjectElevation</c>.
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
                double relZ = ComputeUnhostedPlacementZFt(targetAbsLoc.Z, level.ProjectElevation);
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
                double targetRelZ = ComputeUnhostedPlacementZFt(targetAbsLoc.Z, level.ProjectElevation);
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
                    WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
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

            // Native Family Protection (ARC-241): never compile/overwrite an unowned native Revit family
            // matching this component_family name under --families existing (default) or --families new.
            var compCandidates = NativeFamilyPolicyHelper.CollectCandidateFamilyNames(rawFamName, famName);
            Family existingNativeFam = FindExistingLoadedFamily(b.Doc, compCandidates);
            Family reusedNativeFamily = null;
            if (existingNativeFam != null)
            {
                bool isOwned = IsBimmuxOwnedFamily(b.Doc, existingNativeFam);
                string storedHash = ElementTracker.TryRead(existingNativeFam)?.ContentHash;
                var policyDecision = NativeFamilyPolicyHelper.EvaluateFamilyPolicy(
                    b.FamilyPolicy,
                    existingFamilyLoaded: true,
                    existingIsBimmuxOwned: isOwned,
                    def: null,
                    existingTrackedHash: storedHash);

                if (policyDecision.Action == NativeFamilyPolicyHelper.ActionBlockedNative)
                {
                    var allBlockedNames = new List<string>(compCandidates) { existingNativeFam.Name };
                    b.RecordBlockedFamily(null, allBlockedNames);
                    b.Warnings.Add(NativeFamilyPolicyHelper.BuildNativeCollisionWarning(syncKey, existingNativeFam.Name));
                    throw NativeFamilyPolicyHelper.BuildBlockedFamilyCollisionException(syncKey, existingNativeFam.Name);
                }

                if (policyDecision.Action == NativeFamilyPolicyHelper.ActionReuseNative)
                {
                    double docUnitsToMm = b.Ctx.ToFeet(1.0) * 304.8;
                    var existingBounds = TryReadRevitFamilyBoundsMm(b.Doc, existingNativeFam, requestedTypeName);
                    var incomingBounds = NativeFamilyPolicyHelper.TryExtractElementBoundsMm(el, docUnitsToMm);
                    var diff = NativeFamilyPolicyHelper.CompareFamilyBounds(existingBounds, incomingBounds);
                    if (diff != null && diff.ExceedsTolerance)
                        b.Warnings.Add(NativeFamilyPolicyHelper.BuildGeometryDiffWarning(syncKey, existingNativeFam.Name, diff));
                    reusedNativeFamily = existingNativeFam;
                }
                else if (policyDecision.WarnOnReplace)
                {
                    b.Warnings.Add(NativeFamilyPolicyHelper.BuildNativeReplaceWarning(syncKey, existingNativeFam.Name, isPlan: false));
                }
            }

            string tempDir = null;
            bool usedFallback = false;

            try
            {
                Family loadedFamily = reusedNativeFamily;
                if (loadedFamily == null)
                {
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

                    tempDir = Path.Combine(Path.GetTempPath(), "bimmux_rfa_" + Guid.NewGuid().ToString("N"));
                    Directory.CreateDirectory(tempDir);
                    string rfaPath = Path.Combine(tempDir, famName + ".rfa");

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

                    b.Doc.LoadFamily(rfaPath, new BimmuxFamilyLoadOptions(overwriteTypeParams), out loadedFamily);
                    if (loadedFamily == null)
                        loadedFamily = FindExistingLoadedFamily(b.Doc, compCandidates);

                    if (loadedFamily == null)
                        throw new InvalidOperationException($"Failed loading generated component family '{famName}' from '{rfaPath}'.");

                    // Stamp explicit bimmux ownership provenance on newly created/replaced component families.
                    try { ElementTracker.WriteOriginOwner(loadedFamily, ElementTracker.OriginOwnerBimmuxCreated); } catch { }
                    MarkBimmuxOwnedFamilySymbols(b.Doc, loadedFamily);
                }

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
                    WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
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
                if (!string.IsNullOrEmpty(tempDir))
                {
                    try { Directory.Delete(tempDir, recursive: true); } catch { }
                }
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

        /// <summary>
        /// Pure-managed hosted door/window <c>hand</c> vector derived from <c>facing</c> (ARC-248):
        /// - Unmirrored (<c>mirrored == false</c>): right-handed <c>(facingY, -facingX, 0)</c> so
        ///   <c>hand x facing = +Z</c> and Revit places the instance with <c>Mirrored == false</c>.
        /// - Mirrored (<c>mirrored == true</c>): left-handed <c>(-facingY, facingX, 0)</c> so
        ///   <c>hand x facing = -Z</c> and Revit mirrors the instance (<c>Mirrored == true</c>).
        /// </summary>
        internal static (double X, double Y, double Z) ComputeHostedHandFromFacing(
            double facingX, double facingY, bool mirrored)
        {
            return mirrored
                ? (-facingY, facingX, 0.0)
                : (facingY, -facingX, 0.0);
        }

        /// <summary>
        /// Returns true when the 2D XY frame <c>(hand, facing)</c> is right-handed
        /// (<c>hand x facing = +Z</c>), matching an unmirrored Revit hosted family instance.
        /// </summary>
        internal static bool IsHostedFrameRightHanded(
            double handX, double handY, double facingX, double facingY)
        {
            return (handX * facingY - handY * facingX) > 1e-9;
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

        /// <summary>
        /// Pure-managed mirror plane normal for an unhosted IR <c>family_instance</c> with
        /// <c>mirrored: true</c> at <paramref name="rotDeg"/>.
        /// Reflecting across the vertical plane through <c>location</c> with normal
        /// <c>(cos(rot), sin(rot), 0)</c> flips local X (<c>x -> -x</c>) while preserving local Y,
        /// so <c>Mirror(normal) * Rot(rot) = Rot(rot) * MirrorX</c>, matching
        /// <c>bimmux-geom::InstanceFrame::from_pos_rot</c>.
        /// </summary>
        internal static (double X, double Y, double Z) ComputeUnhostedMirrorPlaneNormal(double rotDeg)
        {
            double rad = rotDeg * Math.PI / 180.0;
            return (Math.Cos(rad), Math.Sin(rad), 0.0);
        }

        /// <summary>
        /// Pure-managed rotation extraction for an unhosted <c>FamilyInstance</c> from its
        /// transform's XY basis vectors and mirror state. Because local Y is unaffected by
        /// local-X mirroring (<c>BasisY = (-sin(rot), cos(rot))</c>, <c>BasisX = (sx*cos(rot), sx*sin(rot))</c>),
        /// this recovers the exact IR <c>rotation_deg</c> (in radians) for both mirrored and unmirrored instances.
        /// </summary>
        internal static bool TryExtractUnhostedInstanceRotationRad(
            double basisXX,
            double basisXY,
            double basisYX,
            double basisYY,
            bool isMirrored,
            out double rotationRad)
        {
            double lenY = Math.Sqrt(basisYX * basisYX + basisYY * basisYY);
            if (lenY > 1e-6)
            {
                rotationRad = Math.Atan2(-basisYX / lenY, basisYY / lenY);
                return true;
            }
            double lenX = Math.Sqrt(basisXX * basisXX + basisXY * basisXY);
            if (lenX > 1e-6)
            {
                double sx = isMirrored ? -1.0 : 1.0;
                rotationRad = Math.Atan2((sx * basisXY) / lenX, (sx * basisXX) / lenX);
                return true;
            }
            rotationRad = 0.0;
            return false;
        }

        private static FamilyInstance MirrorUnhostedFamilyInstanceInPlace(
            BimBuildContext b,
            FamilyInstance inst,
            XYZ pivot,
            (double X, double Y, double Z) normalTuple,
            string syncKey)
        {
            if (inst == null) return null;
            try
            {
                var normal = new XYZ(normalTuple.X, normalTuple.Y, normalTuple.Z).Normalize();
                var mirrorPlane = Plane.CreateByNormalAndOrigin(normal, pivot);
                ElementTransformUtils.MirrorElements(
                    b.Doc,
                    new List<ElementId> { inst.Id },
                    mirrorPlane,
                    mirrorCopies: false);
                b.Doc.Regenerate();
                var refreshed = b.Doc.GetElement(inst.Id) as FamilyInstance;
                if (refreshed != null && refreshed.IsValidObject)
                    return refreshed;
            }
            catch (Autodesk.Revit.Exceptions.ApplicationException ex)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "placement_mirror",
                    ["severity"] = "warning",
                    ["code"] = "FAMILY_INSTANCE_MIRROR_FAILED",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Unhosted family_instance '{syncKey}' could not be mirrored in place: {ex.Message}"
                });
            }
            return inst;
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
