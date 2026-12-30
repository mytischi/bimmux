using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Stair builders (native Revit stairs + stepped DirectShape fallback) and pure-managed stair geometry helpers.
    /// </summary>
    internal static partial class BimBuilder
    {
        // ------------------------------------------------------------------
        // Stairs, Ramps, and Railings (native Revit API builders + pure-managed helpers)
        // ------------------------------------------------------------------

        internal sealed class StairRunGeometryResult
        {
            public (double X, double Y, double Z) StartFt { get; set; }
            public (double X, double Y, double Z) EndFt { get; set; }
            public double RunLengthFt { get; set; }
            public double WidthFt { get; set; }
            public double DirX { get; set; }
            public double DirY { get; set; }
        }

        /// <summary>
        /// Pure-managed desired riser count calculation for stairs.
        /// Uses explicit <paramref name="explicitRiserCount"/> when >= 2; otherwise divides
        /// <paramref name="totalHeightFt"/> by <paramref name="maxRiserHeightFt"/> (default 180 mm).
        /// </summary>
        internal static int ComputeDesiredRisers(
            double totalHeightFt,
            int? explicitRiserCount,
            double? maxRiserHeightFt = null)
        {
            if (explicitRiserCount.HasValue && explicitRiserCount.Value >= 1)
                return Math.Max(2, explicitRiserCount.Value);

            double maxRiser = (maxRiserHeightFt.HasValue && maxRiserHeightFt.Value > 1e-4)
                ? maxRiserHeightFt.Value
                : (180.0 / 304.8);
            int count = (int)Math.Ceiling(Math.Max(totalHeightFt, 0.01) / maxRiser);
            return Math.Max(2, count);
        }

        /// <summary>
        /// Pure-managed top-offset and effective total height calculation for stairs constrained
        /// between <paramref name="baseLevelElevFt"/> and <paramref name="topLevelElevFt"/>.
        /// </summary>
        internal static (double TopOffsetFt, double EffectiveHeightFt) ComputeStairTopOffsetFt(
            double baseLevelElevFt,
            double baseOffsetFt,
            double topLevelElevFt,
            double? explicitTopOffsetFt,
            double? explicitHeightFt)
        {
            double baseElevFt = baseLevelElevFt + baseOffsetFt;
            if (explicitHeightFt.HasValue && explicitHeightFt.Value > 1e-4)
            {
                double topOff = (baseElevFt + explicitHeightFt.Value) - topLevelElevFt;
                return (topOff, explicitHeightFt.Value);
            }

            double topOffset = explicitTopOffsetFt ?? 0.0;
            double effHeight = (topLevelElevFt + topOffset) - baseElevFt;
            return (topOffset, effHeight);
        }

        /// <summary>
        /// Pure-managed straight stair run geometry calculator supporting both explicit
        /// <c>start</c>+<c>end</c> and shorthand <c>start</c>+<c>angle_deg</c>+<c>length</c>
        /// (falling back to <c>(riserCount - 1) * treadDepthFt</c> when length is omitted).
        /// Always outputs a horizontal location path at Z = <paramref name="runBaseElevFt"/>.
        /// </summary>
        internal static StairRunGeometryResult ComputeStairRunGeometry(
            (double X, double Y, double Z) startFt,
            (double X, double Y, double Z)? endFt,
            double? angleDeg,
            double? lengthFt,
            double? widthFt,
            double defaultWidthFt,
            double treadDepthFt,
            int riserCount,
            double runBaseElevFt)
        {
            double effWidth = (widthFt.HasValue && widthFt.Value > 1e-4)
                ? widthFt.Value
                : (defaultWidthFt > 1e-4 ? defaultWidthFt : (1200.0 / 304.8));
            double effTread = treadDepthFt > 1e-4 ? treadDepthFt : (280.0 / 304.8);
            int effRisers = Math.Max(2, riserCount);

            double sx = startFt.X;
            double sy = startFt.Y;
            double ex, ey, runLen, dx, dy;

            if (endFt.HasValue)
            {
                ex = endFt.Value.X;
                ey = endFt.Value.Y;
                double vx = ex - sx;
                double vy = ey - sy;
                runLen = Math.Sqrt(vx * vx + vy * vy);
                if (runLen < 1e-6)
                    throw new ArgumentException("Stair run start and end points coincide in XY.");
                dx = vx / runLen;
                dy = vy / runLen;
            }
            else
            {
                double rad = (angleDeg ?? 0.0) * Math.PI / 180.0;
                dx = Math.Cos(rad);
                dy = Math.Sin(rad);
                runLen = (lengthFt.HasValue && lengthFt.Value > 1e-4)
                    ? lengthFt.Value
                    : Math.Max(1, effRisers - 1) * effTread;
                ex = sx + dx * runLen;
                ey = sy + dy * runLen;
            }

            return new StairRunGeometryResult
            {
                StartFt = (sx, sy, runBaseElevFt),
                EndFt = (ex, ey, runBaseElevFt),
                RunLengthFt = runLen,
                WidthFt = effWidth,
                DirX = dx,
                DirY = dy
            };
        }

        private static double NarrowestStairRunFt(BimBuildContext b, Dictionary<string, object> el, double defaultWidthFt)
        {
            double width = defaultWidthFt;
            if (el.TryGetValue("runs", out var runsObj) && runsObj is IList<object> runs)
            {
                foreach (var run in runs.OfType<Dictionary<string, object>>())
                {
                    if (TryGetOptionalDouble(run, "width") is double w && w > 0.0)
                        width = Math.Min(width, b.Ctx.ToFeet(w));
                }
            }
            return width;
        }

        /// <summary>
        /// Height of a run or a landing above the stairs base. The IR elevation is absolute, like the Z of its points;
        /// files that carry a height above the base instead are recognised by the numbers.
        /// </summary>
        private static double RelativeStairElevationFt(
            BimBuildContext b,
            double rawElev,
            Dictionary<string, object> part,
            string pointsKey,
            double stairsBaseZFt,
            double stairsHeightFt)
        {
            const double tolFt = 1.0 / 304.8;
            double absoluteFt = b.Ctx.ToRevitXyz(new List<object> { 0.0, 0.0, rawElev }).Z;
            if (absoluteFt >= stairsBaseZFt - tolFt &&
                part.TryGetValue(pointsKey, out var points) &&
                FirstPointZ(points) is double pointZ &&
                Math.Abs(b.Ctx.ToFeet(pointZ - rawElev)) < tolFt)
                return Math.Max(0.0, absoluteFt - stairsBaseZFt);
            return ComputeRelativeStairElevationFt(b.Ctx.ToFeet(rawElev), stairsBaseZFt, stairsHeightFt);
        }

        /// <summary>Z of the first point of a point, a list of points or a list of curves.</summary>
        internal static double? FirstPointZ(object value)
        {
            if (value is Dictionary<string, object> curve)
                return curve.TryGetValue("start", out var start) ? FirstPointZ(start) : null;
            if (!(value is IList<object> list) || list.Count == 0)
                return null;
            if (list[0] is IList<object> || list[0] is Dictionary<string, object>)
                return FirstPointZ(list[0]);
            if (list.Count != 3)
                return null;
            try { return Convert.ToDouble(list[2]); }
            catch { return null; }
        }

        /// <summary>
        /// Side profile of a monolithic flight: distance along the run and height above its base. The last riser
        /// belongs to the landing or the floor above, so a flight of N risers has N-1 treads (same body as bimmux-geom).
        /// </summary>
        internal static List<(double S, double Z)> ComputeStairFlightProfileFt(
            double lengthFt,
            int riserCount,
            double riserFt,
            double waistFt)
        {
            int treads = Math.Max(1, riserCount - 1);
            double treadFt = lengthFt / treads;
            double topFt = riserFt * treads;
            double cosPitch = lengthFt / Math.Sqrt(lengthFt * lengthFt + topFt * topFt);
            double waistVerticalFt = Math.Min(waistFt / Math.Max(cosPitch, 0.35), waistFt * 2.8);

            var profile = new List<(double S, double Z)> { (0.0, 0.0) };
            for (int i = 0; i < treads; i++)
            {
                profile.Add((i * treadFt, (i + 1) * riserFt));
                profile.Add(((i + 1) * treadFt, (i + 1) * riserFt));
            }
            double footFt = waistVerticalFt * lengthFt / topFt;
            if (footFt < lengthFt - 1.0 / 304.8)
            {
                profile.Add((lengthFt, Math.Max(topFt - waistVerticalFt, 1.0 / 304.8)));
                profile.Add((footFt, 0.0));
            }
            else
            {
                profile.Add((lengthFt, 0.0));
            }
            return profile;
        }

        internal static double ComputeRelativeStairElevationFt(
            double rawElevFt,
            double stairsBaseZFt,
            double stairsHeightFt)
        {
            // The base read back from Revit differs from the IR value by rounding.
            if (stairsBaseZFt > 1e-4 && rawElevFt > stairsHeightFt + 1e-4 && rawElevFt >= stairsBaseZFt - 1e-3)
                return Math.Max(0.0, rawElevFt - stairsBaseZFt);
            return Math.Max(0.0, rawElevFt);
        }

        private static bool TryReadPointFt(CoordContext ctx, object raw, double defaultZFt, out XYZ pt)
        {
            pt = null;
            if (!(raw is IList<object> list) || list.Count < 2)
                return false;
            double x = Convert.ToDouble(list[0]);
            double y = Convert.ToDouble(list[1]);
            if (list.Count >= 3)
            {
                pt = ctx.ToRevitXyz(x, y, Convert.ToDouble(list[2]));
            }
            else
            {
                var p = ctx.ToRevitXyz(x, y, 0.0);
                pt = new XYZ(p.X, p.Y, defaultZFt);
            }
            return true;
        }

        private static StairsRunJustification ParseStairsRunJustification(string raw)
        {
            switch ((raw ?? "center").Trim().ToLowerInvariant())
            {
                case "left": return StairsRunJustification.Left;
                case "right": return StairsRunJustification.Right;
                case "left_exterior":
                case "leftexterior": return StairsRunJustification.LeftExterior;
                case "right_exterior":
                case "rightexterior": return StairsRunJustification.RightExterior;
                default: return StairsRunJustification.Center;
            }
        }

        private static Curve FlattenCurveToZ(Curve c, double zFt, double shortCurveTol)
        {
            var plane = Plane.CreateByNormalAndOrigin(XYZ.BasisZ, new XYZ(0.0, 0.0, zFt));
            return ProjectCurveOntoPlane(c, plane, shortCurveTol);
        }

        private static List<Curve> BuildFlattenedLineOrArcCurves(
            IList<object> rawCurves,
            CoordContext ctx,
            double zFt,
            double shortCurveTol)
        {
            var result = new List<Curve>();
            if (rawCurves == null) return result;
            foreach (var item in rawCurves)
            {
                if (!(item is Dictionary<string, object> cDict)) continue;
                var c = GeometryConverter.ToRevitCurve(cDict, ctx, shortCurveTol);
                var flat = FlattenCurveToZ(c, zFt, shortCurveTol);
                if (flat is Line || flat is Arc)
                {
                    result.Add(flat);
                }
                else
                {
                    // Tessellate splines into bound line segments for Revit Stairs/Railing APIs
                    var pts = flat.Tessellate();
                    for (int i = 0; i < pts.Count - 1; i++)
                    {
                        var a = new XYZ(pts[i].X, pts[i].Y, zFt);
                        var bPt = new XYZ(pts[i + 1].X, pts[i + 1].Y, zFt);
                        if (a.DistanceTo(bPt) > shortCurveTol)
                            result.Add(Line.CreateBound(a, bPt));
                    }
                }
            }
            return result;
        }

        private static CurveLoop BuildOpenOrClosedHorizontalCurveLoop(
            IList<object> rawCurves,
            CoordContext ctx,
            double zFt,
            double shortCurveTol,
            bool requireClosed)
        {
            var curves = BuildFlattenedLineOrArcCurves(rawCurves, ctx, zFt, shortCurveTol);
            if (curves.Count == 0)
                throw new ArgumentException("Curve list must contain at least one valid curve.");

            double snapTol = 1.5 / 304.8;
            int limit = requireClosed ? curves.Count : curves.Count - 1;
            for (int i = 0; i < limit; i++)
            {
                int next = (i + 1) % curves.Count;
                var endA = curves[i].GetEndPoint(1);
                var startB = curves[next].GetEndPoint(0);
                double gap = endA.DistanceTo(startB);
                if (gap > snapTol)
                {
                    double gapMm = Math.Round(UnitUtils.ConvertFromInternalUnits(gap, UnitTypeId.Millimeters), 2);
                    throw new BimmuxException(
                        "UNCLOSED_LOOP",
                        $"Curve chain has a gap of {gapMm} mm between segment {i} end and segment {next} start.",
                        hint: "Ensure consecutive curve endpoints match within 1.5 mm.",
                        retryable: false,
                        field: requireClosed ? "boundary" : "path");
                }
                if (gap > 1e-9 && gap <= snapTol && curves[next] is Line nextLine)
                {
                    var endB = nextLine.GetEndPoint(1);
                    if (endA.DistanceTo(endB) > shortCurveTol)
                        curves[next] = Line.CreateBound(endA, endB);
                }
            }

            var loop = new CurveLoop();
            foreach (var c in curves)
                loop.Append(c);
            return loop;
        }

        private static Level ResolveTopLevelForStair(BimBuildContext b, Dictionary<string, object> el, Level baseLevel, string syncKey)
        {
            var topLevelName = JsonCodec.GetString(el, "top_level");
            if (!string.IsNullOrWhiteSpace(topLevelName))
                return ResolveLevel(b, topLevelName, syncKey);

            // Pick the lowest level strictly above baseLevel
            return b.LevelsByName.Values
                .Where(l => l != null && l.IsValidObject && l.ProjectElevation > baseLevel.ProjectElevation + 1e-4)
                .OrderBy(l => l.ProjectElevation)
                .FirstOrDefault();
        }

        private static BimApplyItemResult BuildSteppedDirectShapeStairFallback(
            BimBuildContext b,
            Dictionary<string, object> el,
            TrackRecord existing,
            Level baseLevel,
            double baseOffsetFt,
            double heightFt,
            double defaultWidthFt,
            double treadDepthFt,
            int desiredRisers,
            double waistThicknessFt,
            string syncKey)
        {
            double baseZFt = baseLevel.ProjectElevation + baseOffsetFt;
            double riserHeightFt = heightFt / Math.Max(1, desiredRisers);
            var solids = new List<GeometryObject>();
            var matId = ResolveMaterialId(b, JsonCodec.GetString(el, "material"), syncKey);

            void AddStraightSteps(StairRunGeometryResult geom, int runRisers, double runBaseZ)
            {
                var right = new XYZ(geom.DirY, -geom.DirX, 0.0);
                var origin = new XYZ(geom.StartFt.X, geom.StartFt.Y, runBaseZ) - right.Multiply(geom.WidthFt * 0.5);
                var points = ComputeStairFlightProfileFt(geom.RunLengthFt, runRisers, riserHeightFt, waistThicknessFt)
                    .Select(p => new XYZ(origin.X + geom.DirX * p.S, origin.Y + geom.DirY * p.S, origin.Z + p.Z))
                    .ToList();
                var loop = new CurveLoop();
                for (int i = 0; i < points.Count; i++)
                    loop.Append(Line.CreateBound(points[i], points[(i + 1) % points.Count]));
                solids.Add(GeometryCreationUtilities.CreateExtrusionGeometry(
                    new List<CurveLoop> { loop }, right, geom.WidthFt));
            }

            if (el.TryGetValue("runs", out var runsObj) && runsObj is IList<object> runsList && runsList.Count > 0)
            {
                double curZ = baseZFt;
                int remainingRisers = desiredRisers;
                int runIdx = 0;
                foreach (var rItem in runsList.OfType<Dictionary<string, object>>())
                {
                    runIdx++;
                    int rCount = TryGetOptionalDouble(rItem, "riser_count") is double rc && rc >= 1
                        ? (int)Math.Round(rc)
                        : Math.Max(1, remainingRisers / Math.Max(1, runsList.Count - runIdx + 1));
                    remainingRisers = Math.Max(1, remainingRisers - rCount);

                    double? rawBaseElev = TryGetOptionalDouble(rItem, "base_elevation");
                    double runBaseZ = rawBaseElev.HasValue
                        ? baseZFt + RelativeStairElevationFt(b, rawBaseElev.Value, rItem, "start", baseZFt, heightFt)
                        : curZ;

                    if (TryReadPointFt(b.Ctx, rItem.TryGetValue("start", out var sObj) ? sObj : null, runBaseZ, out var sPt))
                    {
                        XYZ ePt = null;
                        if (rItem.TryGetValue("end", out var eObj))
                            TryReadPointFt(b.Ctx, eObj, runBaseZ, out ePt);
                        double? ang = TryGetOptionalDouble(rItem, "angle_deg") ?? TryGetOptionalDouble(rItem, "angle");
                        if (ang.HasValue) ang = ang.Value + b.Ctx.RotationRad * 180.0 / Math.PI;
                        double? lenFt = TryGetOptionalDouble(rItem, "length") is double lv ? (double?)b.Ctx.ToFeet(lv) : null;
                        double? wFt = TryGetOptionalDouble(rItem, "width") is double wv ? (double?)b.Ctx.ToFeet(wv) : null;

                        var g = ComputeStairRunGeometry(
                            (sPt.X, sPt.Y, sPt.Z),
                            ePt != null ? ((double, double, double)?)(ePt.X, ePt.Y, ePt.Z) : null,
                            ang,
                            lenFt,
                            wFt,
                            defaultWidthFt,
                            treadDepthFt,
                            rCount,
                            runBaseZ);
                        AddStraightSteps(g, rCount, runBaseZ);
                        curZ = runBaseZ + rCount * riserHeightFt;
                    }
                }
            }
            else if (TryReadPointFt(b.Ctx, el.TryGetValue("start", out var shStart) ? shStart : null, baseZFt, out var startPt))
            {
                XYZ endPt = null;
                if (el.TryGetValue("end", out var shEnd))
                    TryReadPointFt(b.Ctx, shEnd, baseZFt, out endPt);
                double? ang = TryGetOptionalDouble(el, "angle_deg") ?? TryGetOptionalDouble(el, "angle");
                if (ang.HasValue) ang = ang.Value + b.Ctx.RotationRad * 180.0 / Math.PI;
                double? lenFt = TryGetOptionalDouble(el, "length") is double lv ? (double?)b.Ctx.ToFeet(lv) : null;
                var g = ComputeStairRunGeometry(
                    (startPt.X, startPt.Y, startPt.Z),
                    endPt != null ? ((double, double, double)?)(endPt.X, endPt.Y, endPt.Z) : null,
                    ang,
                    lenFt,
                    defaultWidthFt,
                    defaultWidthFt,
                    treadDepthFt,
                    desiredRisers,
                    baseZFt);
                AddStraightSteps(g, desiredRisers, baseZFt);
            }

            if (el.TryGetValue("landings", out var landObj) && landObj is IList<object> landingsList)
            {
                foreach (var lDict in landingsList.OfType<Dictionary<string, object>>())
                {
                    if (!lDict.TryGetValue("boundary", out var bndObj) || !(bndObj is IList<object> rawBnd) || rawBnd.Count < 3)
                        continue;
                    double lElevRel = TryGetOptionalDouble(lDict, "elevation") is double le
                        ? RelativeStairElevationFt(b, le, lDict, "boundary", baseZFt, heightFt)
                        : heightFt * 0.5;
                    double lThick = TryGetOptionalDouble(lDict, "thickness") is double lt && lt > 1e-4
                        ? b.Ctx.ToFeet(lt)
                        : waistThicknessFt;
                    double zTop = baseZFt + lElevRel;
                    var loop = BuildOpenOrClosedHorizontalCurveLoop(rawBnd, b.Ctx, zTop - lThick, b.ShortCurveTol, requireClosed: true);
                    var solid = GeometryCreationUtilities.CreateExtrusionGeometry(new List<CurveLoop> { loop }, XYZ.BasisZ, Math.Max(0.05, lThick));
                    if (solid != null && solid.Volume > 1e-9)
                        solids.Add(solid);
                }
            }

            if (solids.Count == 0)
                throw new ArgumentException($"Stair '{syncKey}' requires 'runs' or shorthand 'start' + ('end' or 'angle_deg'/'length').");

            var catId = new ElementId(BuiltInCategory.OST_Stairs);
            if (!DirectShape.IsValidCategoryId(catId, b.Doc))
                catId = new ElementId(BuiltInCategory.OST_GenericModel);

            DirectShape ds;
            string action;
            if (existing?.Element is DirectShape existingDs && existingDs.Category?.Id == catId)
            {
                existingDs.SetShape(solids);
                ds = existingDs;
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
                ds = DirectShape.CreateElement(b.Doc, catId);
                ds.ApplicationId = "bimmux";
                ds.ApplicationDataId = syncKey;
                ds.Name = JsonCodec.GetString(el, "name") ?? syncKey;
                ds.SetShape(solids);
                action = recreated ? "recreated" : "created";
            }

            var ifcSpec = ExtractIfcExportSpec(el);
            if (string.IsNullOrWhiteSpace(ifcSpec.ElementClass))
                TrySetBuiltInStringParam(b, ds, BuiltInParameter.IFC_EXPORT_ELEMENT_AS, "default stair ifc", "IfcStair", syncKey);

            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "stair_builder",
                ["severity"] = "warning",
                ["code"] = "STAIR_DIRECTSHAPE_FALLBACK",
                ["sync_key"] = syncKey,
                ["message"] = $"No upper level exists above '{baseLevel.Name}'; created stepped DirectShape stair in OST_Stairs."
            });

            return new BimApplyItemResult { Element = ds, Action = action };
        }

        private static BimApplyItemResult UpsertStair(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var baseLevel = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var topLevel = ResolveTopLevelForStair(b, el, baseLevel, syncKey);

            double baseOffsetFt = b.Ctx.ToFeet(GetDouble(el, "base_offset", 0.0));
            double? explicitTopOffFt = TryGetOptionalDouble(el, "top_offset") is double tov ? (double?)b.Ctx.ToFeet(tov) : null;
            double? explicitHeightFt = TryGetOptionalDouble(el, "height") is double hv && hv > 0.0 ? (double?)b.Ctx.ToFeet(hv) : null;
            double defaultWidthFt = b.Ctx.ToFeet(GetDouble(el, "width", b.Ctx.Units == "m" ? 1.2 : 1200.0));
            double? explicitTreadDepthFt = TryGetOptionalDouble(el, "tread_depth") is double td && td > 0.0 ? (double?)b.Ctx.ToFeet(td) : null;
            double treadDepthFt = explicitTreadDepthFt ?? (280.0 / 304.8);
            double waistThicknessFt = b.Ctx.ToFeet(GetDouble(el, "waist_thickness", b.Ctx.Units == "m" ? 0.15 : 150.0));
            int? explicitRiserCount = TryGetOptionalDouble(el, "riser_count") is double rc && rc >= 1 ? (int?)(int)Math.Round(rc) : null;
            bool autoRailings = JsonCodec.GetBool(el, "auto_railings", false);

            // Single-level model fallback: Revit native StairsEditScope strictly requires topLevel.Elevation > baseLevel.Elevation.
            if (topLevel == null || topLevel.ProjectElevation <= baseLevel.ProjectElevation + 1e-4)
            {
                double fallbackHeightFt = explicitHeightFt ?? (3000.0 / 304.8);
                int fallbackRisers = ComputeDesiredRisers(fallbackHeightFt, explicitRiserCount);
                return BuildSteppedDirectShapeStairFallback(
                    b, el, existing, baseLevel, baseOffsetFt, fallbackHeightFt,
                    defaultWidthFt, treadDepthFt, fallbackRisers, waistThicknessFt, syncKey);
            }

            var (topOffsetFt, effectiveHeightFt) = ComputeStairTopOffsetFt(
                baseLevel.ProjectElevation,
                baseOffsetFt,
                topLevel.ProjectElevation,
                explicitTopOffFt,
                explicitHeightFt);

            if (effectiveHeightFt <= 1e-4)
                throw new ArgumentException($"Stair '{syncKey}' has non-positive effective height between '{baseLevel.Name}' and '{topLevel.Name}'.");

            int desiredRisers = ComputeDesiredRisers(effectiveHeightFt, explicitRiserCount);
            var stairsType = ResolveStairsType(
                b,
                JsonCodec.GetString(el, "type_name"),
                syncKey,
                waistThicknessFt,
                TryGetOptionalDouble(el, "waist_thickness").HasValue,
                effectiveHeightFt / desiredRisers,
                treadDepthFt,
                NarrowestStairRunFt(b, el, defaultWidthFt));
            // Respect StairsType calculation rules (MaxRiserHeight / MinTreadDepth) so Revit does not roll back the run transaction.
            try
            {
                if (stairsType.MaxRiserHeight > 1e-4)
                {
                    int minRisersByType = (int)Math.Ceiling((effectiveHeightFt - 1e-5) / stairsType.MaxRiserHeight);
                    if (minRisersByType > desiredRisers)
                        desiredRisers = minRisersByType;
                }
                if (stairsType.MinTreadDepth > 1e-4 && treadDepthFt < stairsType.MinTreadDepth)
                {
                    treadDepthFt = stairsType.MinTreadDepth;
                    if (explicitTreadDepthFt.HasValue && explicitTreadDepthFt.Value < stairsType.MinTreadDepth)
                        explicitTreadDepthFt = stairsType.MinTreadDepth;
                }
            }
            catch { }
            double stairsBaseZFt = baseLevel.ProjectElevation + baseOffsetFt;

            var baseLevelId = baseLevel.Id;
            var topLevelId = topLevel.Id;
            var stairsTypeId = stairsType.Id;

            bool recreated = false;
            if (existing?.Element != null)
            {
                if (existing.Element is Stairs oldStairs)
                {
                    b.PendingStairSideRailings.Remove(oldStairs.Id.Value);
                    try
                    {
                        var oldRailings = oldStairs.GetAssociatedRailings();
                        if (oldRailings != null)
                        {
                            var untrackedOld = oldRailings
                                .Where(rid => b.Doc.GetElement(rid) is Element re && ElementTracker.TryRead(re) == null)
                                .ToList();
                            if (untrackedOld.Count > 0)
                                b.Doc.Delete(untrackedOld);
                        }
                    }
                    catch { }
                }
                if (b.Doc.GetElement(existing.Element.Id) != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                    b.Doc.Delete(existing.Element.Id);
                }
                recreated = true;
            }

            ElementId createdStairsId = ElementId.InvalidElementId;
            Exception scopeError = null;
            bool needsOutsideGroup = false;

            bool ExecuteStairsScope(bool allowFallbackFlag)
            {
                using (var scope = new StairsEditScope(b.Doc, "bimmux stair"))
                {
                    if (!scope.IsPermitted)
                    {
                        if (allowFallbackFlag)
                        {
                            needsOutsideGroup = true;
                            return false;
                        }
                        throw new InvalidOperationException("StairsEditScope is not permitted in the current Revit document state.");
                    }

                    try
                    {
                        createdStairsId = scope.Start(baseLevelId, topLevelId);

                        using (var stx = new Transaction(b.Doc, "bimmux stair components"))
                        {
                            var txPrep = new BimmuxFailuresPreprocessor(false);
                            var txOpts = stx.GetFailureHandlingOptions();
                            txOpts.SetFailuresPreprocessor(txPrep);
                            txOpts.SetClearAfterRollback(true);
                            stx.SetFailureHandlingOptions(txOpts);

                            stx.Start();

                            var stairs = b.Doc.GetElement(createdStairsId) as Stairs
                                ?? throw new InvalidOperationException("Revit failed to create Stairs element inside StairsEditScope.");

                            if (stairs.GetTypeId() != stairsTypeId)
                                stairs.ChangeTypeId(stairsTypeId);

                            var baseOffParam = stairs.get_Parameter(BuiltInParameter.STAIRS_BASE_OFFSET);
                            if (baseOffParam != null && !baseOffParam.IsReadOnly)
                                baseOffParam.Set(baseOffsetFt);

                            var topOffParam = stairs.get_Parameter(BuiltInParameter.STAIRS_TOP_OFFSET);
                            if (topOffParam != null && !topOffParam.IsReadOnly)
                                topOffParam.Set(topOffsetFt);

                            try { stairs.DesiredRisersNumber = desiredRisers; } catch { }
                            if (explicitTreadDepthFt.HasValue)
                            {
                                try { stairs.ActualTreadDepth = explicitTreadDepthFt.Value; } catch { }
                            }

                            b.Doc.Regenerate();

                            double actualStairsBaseZ = stairs.BaseElevation;
                            double actualTreadDepth = stairs.ActualTreadDepth > 1e-4 ? stairs.ActualTreadDepth : treadDepthFt;
                            double actualRiserH = stairs.ActualRiserHeight > 1e-4 ? stairs.ActualRiserHeight : (effectiveHeightFt / desiredRisers);

                            var createdRuns = new List<StairsRun>();

                            if (el.TryGetValue("runs", out var runsObj) && runsObj is IList<object> runsList && runsList.Count > 0)
                            {
                                double nextRunBaseZ = actualStairsBaseZ;
                                int remainingRisers = desiredRisers;
                                int runIndex = 0;

                                foreach (var rDict in runsList.OfType<Dictionary<string, object>>())
                                {
                                    runIndex++;
                                    var runType = (JsonCodec.GetString(rDict, "type", "straight") ?? "straight").Trim().ToLowerInvariant();
                                    int rCount = TryGetOptionalDouble(rDict, "riser_count") is double rrc && rrc >= 1
                                        ? (int)Math.Round(rrc)
                                        : Math.Max(2, remainingRisers / Math.Max(1, runsList.Count - runIndex + 1));
                                    remainingRisers = Math.Max(2, remainingRisers - rCount);

                                    double? rawBaseElev = TryGetOptionalDouble(rDict, "base_elevation");
                                    double runBaseAbsZ = rawBaseElev.HasValue
                                        ? actualStairsBaseZ + RelativeStairElevationFt(b, rawBaseElev.Value, rDict, runType == "sketched" ? "boundary" : "start", actualStairsBaseZ, effectiveHeightFt)
                                        : nextRunBaseZ;
                                    if (runBaseAbsZ < actualStairsBaseZ)
                                        runBaseAbsZ = actualStairsBaseZ;

                                    if (runType == "sketched")
                                    {
                                        double relElev = Math.Max(0.0, runBaseAbsZ - actualStairsBaseZ);
                                        var bndCurves = BuildFlattenedLineOrArcCurves(
                                            rDict.TryGetValue("boundary", out var rbObj) ? rbObj as IList<object> : null,
                                            b.Ctx, runBaseAbsZ, b.ShortCurveTol);
                                        var riserCurves = BuildFlattenedLineOrArcCurves(
                                            rDict.TryGetValue("risers", out var rrObj) ? rrObj as IList<object> : null,
                                            b.Ctx, runBaseAbsZ, b.ShortCurveTol);
                                        var pathCurves = BuildFlattenedLineOrArcCurves(
                                            rDict.TryGetValue("path", out var rpObj) ? rpObj as IList<object> : null,
                                            b.Ctx, runBaseAbsZ, b.ShortCurveTol);

                                        var sketchedRun = StairsRun.CreateSketchedRun(
                                            b.Doc, createdStairsId, relElev, bndCurves, riserCurves, pathCurves);
                                        createdRuns.Add(sketchedRun);
                                        nextRunBaseZ = actualStairsBaseZ + sketchedRun.TopElevation;
                                    }
                                    else
                                    {
                                        if (!TryReadPointFt(b.Ctx, rDict.TryGetValue("start", out var sObj) ? sObj : null, runBaseAbsZ, out var startPt))
                                            throw new ArgumentException($"Straight stair run #{runIndex} requires 'start'.");

                                        XYZ endPt = null;
                                        if (rDict.TryGetValue("end", out var eObj))
                                            TryReadPointFt(b.Ctx, eObj, runBaseAbsZ, out endPt);

                                        double? ang = TryGetOptionalDouble(rDict, "angle_deg") ?? TryGetOptionalDouble(rDict, "angle");
                                        if (ang.HasValue) ang = ang.Value + b.Ctx.RotationRad * 180.0 / Math.PI;
                                        double? lenFt = TryGetOptionalDouble(rDict, "length") is double lv ? (double?)b.Ctx.ToFeet(lv) : null;
                                        double? wFt = TryGetOptionalDouble(rDict, "width") is double wv ? (double?)b.Ctx.ToFeet(wv) : null;

                                        var geom = ComputeStairRunGeometry(
                                            (startPt.X, startPt.Y, startPt.Z),
                                            endPt != null ? ((double, double, double)?)(endPt.X, endPt.Y, endPt.Z) : null,
                                            ang,
                                            lenFt,
                                            wFt,
                                            defaultWidthFt,
                                            actualTreadDepth,
                                            rCount,
                                            runBaseAbsZ);

                                        var runLine = Line.CreateBound(
                                            new XYZ(geom.StartFt.X, geom.StartFt.Y, geom.StartFt.Z),
                                            new XYZ(geom.EndFt.X, geom.EndFt.Y, geom.EndFt.Z));
                                        var just = ParseStairsRunJustification(JsonCodec.GetString(rDict, "justification", "center"));
                                        var straightRun = StairsRun.CreateStraightRun(b.Doc, createdStairsId, runLine, just);
                                        try { straightRun.ActualRunWidth = geom.WidthFt; } catch { }
                                        createdRuns.Add(straightRun);
                                        nextRunBaseZ = actualStairsBaseZ + straightRun.TopElevation;
                                    }
                                }
                            }
                            else
                            {
                                // Shorthand single straight run: start + (end OR angle_deg/angle + length) + width
                                if (!TryReadPointFt(b.Ctx, el.TryGetValue("start", out var shStart) ? shStart : null, actualStairsBaseZ, out var startPt))
                                    throw new ArgumentException($"Stair '{syncKey}' requires 'runs' or shorthand 'start'.");

                                XYZ endPt = null;
                                if (el.TryGetValue("end", out var shEnd))
                                    TryReadPointFt(b.Ctx, shEnd, actualStairsBaseZ, out endPt);

                                double? ang = TryGetOptionalDouble(el, "angle_deg") ?? TryGetOptionalDouble(el, "angle");
                                if (ang.HasValue) ang = ang.Value + b.Ctx.RotationRad * 180.0 / Math.PI;
                                double? lenFt = TryGetOptionalDouble(el, "length") is double lv ? (double?)b.Ctx.ToFeet(lv) : null;

                                var geom = ComputeStairRunGeometry(
                                    (startPt.X, startPt.Y, startPt.Z),
                                    endPt != null ? ((double, double, double)?)(endPt.X, endPt.Y, endPt.Z) : null,
                                    ang,
                                    lenFt,
                                    defaultWidthFt,
                                    defaultWidthFt,
                                    actualTreadDepth,
                                    desiredRisers,
                                    actualStairsBaseZ);

                                var runLine = Line.CreateBound(
                                    new XYZ(geom.StartFt.X, geom.StartFt.Y, geom.StartFt.Z),
                                    new XYZ(geom.EndFt.X, geom.EndFt.Y, geom.EndFt.Z));
                                var just = ParseStairsRunJustification(JsonCodec.GetString(el, "justification", "center"));
                                var straightRun = StairsRun.CreateStraightRun(b.Doc, createdStairsId, runLine, just);
                                try { straightRun.ActualRunWidth = geom.WidthFt; } catch { }
                                createdRuns.Add(straightRun);
                            }

                            // Landings
                            bool hasExplicitLandingsKey = el.TryGetValue("landings", out var landObj) && landObj is IList<object>;
                            if (hasExplicitLandingsKey && landObj is IList<object> landingsList)
                            {
                                foreach (var lDict in landingsList.OfType<Dictionary<string, object>>())
                                {
                                    if (!lDict.TryGetValue("boundary", out var bndObj) || !(bndObj is IList<object> rawBnd) || rawBnd.Count < 3)
                                        continue;

                                    double relElev = TryGetOptionalDouble(lDict, "elevation") is double le
                                        ? RelativeStairElevationFt(b, le, lDict, "boundary", actualStairsBaseZ, effectiveHeightFt)
                                        : (createdRuns.Count > 0 ? Math.Max(actualRiserH, createdRuns[0].TopElevation) : effectiveHeightFt * 0.5);
                                    double minLandingElev = Math.Max(0.05, actualRiserH * 0.5 + 1e-4);
                                    if (relElev < minLandingElev)
                                        relElev = minLandingElev;

                                    var landingLoop = BuildOpenOrClosedHorizontalCurveLoop(
                                        rawBnd, b.Ctx, actualStairsBaseZ + relElev, b.ShortCurveTol, requireClosed: true);
                                    StairsLanding.CreateSketchedLanding(b.Doc, createdStairsId, landingLoop, relElev);
                                }
                            }
                            else if (!hasExplicitLandingsKey && createdRuns.Count >= 2)
                            {
                                for (int i = 0; i < createdRuns.Count - 1; i++)
                                {
                                    try
                                    {
                                        StairsLanding.CreateAutomaticLanding(b.Doc, createdRuns[i].Id, createdRuns[i + 1].Id);
                                    }
                                    catch (Exception ex)
                                    {
                                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                        {
                                            ["source"] = "stair_builder",
                                            ["severity"] = "warning",
                                            ["sync_key"] = syncKey,
                                            ["message"] = $"Automatic landing between runs {i} and {i + 1} could not be created: {ex.Message}"
                                        });
                                    }
                                }
                            }

                            var txStatus = stx.Commit();
                            if (txPrep.CapturedWarnings.Count > 0)
                                b.Warnings.AddRange(txPrep.CapturedWarnings);
                            if (txStatus != TransactionStatus.Committed)
                            {
                                var errDetails = txPrep.CapturedErrors.Count > 0
                                    ? " Errors: " + string.Join("; ", txPrep.CapturedErrors.Select(e => e.TryGetValue("message", out var m) ? m?.ToString() : ""))
                                    : string.Empty;
                                throw new InvalidOperationException($"Inner stair transaction finished with status '{txStatus}'.{errDetails}");
                            }
                        }

                        var commitPrep = new BimmuxFailuresPreprocessor(false);
                        scope.Commit(commitPrep);
                        if (commitPrep.CapturedWarnings.Count > 0)
                            b.Warnings.AddRange(commitPrep.CapturedWarnings);
                        if (scope.IsActive)
                        {
                            scope.Cancel();
                            throw new InvalidOperationException("StairsEditScope remained active after Commit.");
                        }

                        return true;
                    }
                    catch (Exception ex)
                    {
                        scopeError = ex;
                        try
                        {
                            if (scope.IsActive)
                                scope.Cancel();
                        }
                        catch { }
                        return false;
                    }
                }
            }

            bool ok;
            if (b.TxContext != null)
            {
                ok = b.TxContext.RunOutsideTransaction(() => ExecuteStairsScope(allowFallbackFlag: true));
                if (!ok && needsOutsideGroup)
                {
                    scopeError = null;
                    ok = b.TxContext.RunOutsideTransactionGroup(() => ExecuteStairsScope(allowFallbackFlag: false));
                }
            }
            else
            {
                ok = ExecuteStairsScope(allowFallbackFlag: false);
            }

            if (!ok || createdStairsId == null || createdStairsId == ElementId.InvalidElementId)
            {
                throw scopeError ?? new InvalidOperationException($"Failed creating native Revit Stairs '{syncKey}'.");
            }

            // Back inside the resumed active Transaction: re-fetch stairs and clean up auto-spawned railings
            var createdStairs = b.Doc.GetElement(createdStairsId) as Stairs
                ?? throw new InvalidOperationException($"Stairs element {createdStairsId.Value} not found after StairsEditScope commit.");

            if (!autoRailings)
            {
                b.Doc.Regenerate();
                try
                {
                    var assocIds = createdStairs.GetAssociatedRailings();
                    if (assocIds != null && assocIds.Count > 0)
                    {
                        var toRemove = new List<ElementId>();
                        foreach (var rid in assocIds)
                        {
                            var rEl = b.Doc.GetElement(rid);
                            if (rEl != null && rEl.IsValidObject && ElementTracker.TryRead(rEl) == null)
                                toRemove.Add(rid);
                        }
                        if (toRemove.Count > 0)
                            b.Doc.Delete(toRemove);
                    }
                }
                catch (Exception ex)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "stair_builder",
                        ["severity"] = "warning",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Failed removing auto-spawned stair railings: {ex.Message}"
                    });
                }
            }

            return new BimApplyItemResult { Element = createdStairs, Action = recreated ? "recreated" : "created" };
        }
    }
}
