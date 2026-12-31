using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed per-edge roof slope resolution, geometric boundary-curve matching,
    /// and pull summarization (shared between <see cref="BimBuilder"/> and <see cref="SyncEngine"/>).
    /// </summary>
    internal readonly struct RoofEdgeSlope
    {
        public bool DefinesSlope { get; }
        public double SlopeDeg { get; }
        public double SlopeTan => DefinesSlope ? Math.Tan(SlopeDeg * Math.PI / 180.0) : 0.0;

        public RoofEdgeSlope(bool definesSlope, double slopeDeg)
        {
            if (definesSlope && !double.IsNaN(slopeDeg) && !double.IsInfinity(slopeDeg) && slopeDeg > 1e-6 && slopeDeg < 89.9)
            {
                DefinesSlope = true;
                SlopeDeg = slopeDeg;
            }
            else
            {
                DefinesSlope = false;
                SlopeDeg = 0.0;
            }
        }

        public static RoofEdgeSlope Gable => new RoofEdgeSlope(false, 0.0);
    }

    internal readonly struct RoofEdgeSegment2d
    {
        public double MidX { get; }
        public double MidY { get; }
        public double DirX { get; }
        public double DirY { get; }
        public double Length { get; }

        public RoofEdgeSegment2d(double midX, double midY, double dirX, double dirY, double length)
        {
            MidX = midX;
            MidY = midY;
            double norm = Math.Sqrt(dirX * dirX + dirY * dirY);
            if (norm > 1e-9)
            {
                DirX = dirX / norm;
                DirY = dirY / norm;
            }
            else
            {
                DirX = 0.0;
                DirY = 0.0;
            }
            Length = length;
        }

        public static RoofEdgeSegment2d FromEndpoints(double x0, double y0, double x1, double y1)
        {
            double dx = x1 - x0;
            double dy = y1 - y0;
            double len = Math.Sqrt(dx * dx + dy * dy);
            return new RoofEdgeSegment2d(0.5 * (x0 + x1), 0.5 * (y0 + y1), dx, dy, len);
        }
    }

    internal static class RoofSlopeHelper
    {
        private static double? TryReadDouble(Dictionary<string, object> dict, string key)
        {
            if (dict == null || !dict.TryGetValue(key, out var raw) || raw == null)
                return null;
            if (raw is double d)
                return (double.IsNaN(d) || double.IsInfinity(d)) ? (double?)null : d;
            if (raw is float f)
                return (float.IsNaN(f) || float.IsInfinity(f)) ? (double?)null : (double)f;
            if (raw is int i) return (double)i;
            if (raw is long l) return (double)l;
            if (raw is decimal dec) return (double)dec;
            if (double.TryParse(raw.ToString(), System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out var parsed)
                && !double.IsNaN(parsed) && !double.IsInfinity(parsed))
                return parsed;
            return null;
        }

        private static bool TryReadBool(Dictionary<string, object> dict, string key, out bool value)
        {
            value = false;
            if (dict == null || !dict.TryGetValue(key, out var raw) || raw == null)
                return false;
            if (raw is bool b)
            {
                value = b;
                return true;
            }
            if (bool.TryParse(raw.ToString(), out var parsed))
            {
                value = parsed;
                return true;
            }
            return false;
        }

        /// <summary>
        /// Resolve per-edge <see cref="RoofEdgeSlope"/> entries from IR <c>edge_slopes</c>
        /// with backward-compatible fallback to scalar <c>slope_deg</c>.
        /// </summary>
        internal static List<RoofEdgeSlope> ResolveEdgeSlopes(Dictionary<string, object> el, int edgeCount)
        {
            var result = new List<RoofEdgeSlope>(Math.Max(edgeCount, 0));
            if (edgeCount <= 0)
                return result;

            double? scalarDeg = TryReadDouble(el, "slope_deg");
            var scalarFallback = (scalarDeg.HasValue && scalarDeg.Value > 1e-6 && scalarDeg.Value < 89.9)
                ? new RoofEdgeSlope(true, scalarDeg.Value)
                : RoofEdgeSlope.Gable;

            IList<object> rawEdgeSlopes = null;
            if (el != null && el.TryGetValue("edge_slopes", out var esObj) && esObj is IList<object> list && list.Count > 0)
                rawEdgeSlopes = list;

            for (int i = 0; i < edgeCount; i++)
            {
                if (rawEdgeSlopes != null && i < rawEdgeSlopes.Count && rawEdgeSlopes[i] is Dictionary<string, object> item)
                {
                    bool defines = TryReadBool(item, "defines_slope", out var parsedDefines) && parsedDefines;
                    if (!defines)
                    {
                        result.Add(RoofEdgeSlope.Gable);
                        continue;
                    }
                    double? edgeDeg = TryReadDouble(item, "slope_deg") ?? scalarDeg;
                    if (edgeDeg.HasValue && edgeDeg.Value > 1e-6 && edgeDeg.Value < 89.9)
                        result.Add(new RoofEdgeSlope(true, edgeDeg.Value));
                    else
                        result.Add(RoofEdgeSlope.Gable);
                }
                else
                {
                    result.Add(scalarFallback);
                }
            }

            return result;
        }

        /// <summary>
        /// Match created/observed curves back to target boundary edges geometrically by midpoint
        /// distance and undirected tangent alignment (one-to-one greedy best match), falling back
        /// to index order if geometry is unavailable or degenerate.
        /// </summary>
        internal static int[] MatchCurvesToBoundaryEdges(
            IReadOnlyList<RoofEdgeSegment2d> sourceCurves,
            IReadOnlyList<RoofEdgeSegment2d> targetEdges,
            double midpointTolerance = 0.05)
        {
            int srcCount = sourceCurves?.Count ?? 0;
            int tgtCount = targetEdges?.Count ?? 0;
            var matches = new int[srcCount];
            for (int i = 0; i < srcCount; i++)
                matches[i] = -1;

            if (srcCount == 0 || tgtCount == 0)
                return matches;

            var candidates = new List<(double Score, int SrcIdx, int TgtIdx)>();
            for (int s = 0; s < srcCount; s++)
            {
                var sc = sourceCurves[s];
                for (int t = 0; t < tgtCount; t++)
                {
                    var te = targetEdges[t];
                    double dx = sc.MidX - te.MidX;
                    double dy = sc.MidY - te.MidY;
                    double midDist = Math.Sqrt(dx * dx + dy * dy);
                    if (midDist > midpointTolerance)
                        continue;

                    double absDot = 1.0;
                    if (sc.Length > 1e-6 && te.Length > 1e-6)
                    {
                        absDot = Math.Abs(sc.DirX * te.DirX + sc.DirY * te.DirY);
                        if (absDot < 0.85)
                            continue;
                    }

                    double lenDiff = Math.Abs(sc.Length - te.Length);
                    double score = midDist + (1.0 - absDot) * 1.0 + lenDiff * 0.1;
                    candidates.Add((score, s, t));
                }
            }

            candidates.Sort((a, b) => a.Score.CompareTo(b.Score));
            var usedTgt = new bool[tgtCount];
            foreach (var cand in candidates)
            {
                if (matches[cand.SrcIdx] == -1 && !usedTgt[cand.TgtIdx])
                {
                    matches[cand.SrcIdx] = cand.TgtIdx;
                    usedTgt[cand.TgtIdx] = true;
                }
            }

            // Fallback for any unmatched source curve: prefer same index if unused, else nearest unused.
            for (int s = 0; s < srcCount; s++)
            {
                if (matches[s] != -1) continue;
                if (s < tgtCount && !usedTgt[s])
                {
                    matches[s] = s;
                    usedTgt[s] = true;
                    continue;
                }
                int bestT = -1;
                double bestDist = double.PositiveInfinity;
                var sc = sourceCurves[s];
                for (int t = 0; t < tgtCount; t++)
                {
                    if (usedTgt[t]) continue;
                    double dx = sc.MidX - targetEdges[t].MidX;
                    double dy = sc.MidY - targetEdges[t].MidY;
                    double d = Math.Sqrt(dx * dx + dy * dy);
                    if (d < bestDist)
                    {
                        bestDist = d;
                        bestT = t;
                    }
                }
                if (bestT >= 0)
                {
                    matches[s] = bestT;
                    usedTgt[bestT] = true;
                }
                else
                {
                    matches[s] = s % tgtCount;
                }
            }

            return matches;
        }

        /// <summary>
        /// Summarize pulled per-edge roof slopes (in boundary edge order) into optional scalar
        /// <c>slope_deg</c> and optional <c>edge_slopes</c> array.
        /// Emits <c>edge_slopes</c> whenever edges differ or any edge has <c>defines_slope == false</c>
        /// alongside sloped edges.
        /// </summary>
        internal static (double? ScalarSlopeDeg, List<Dictionary<string, object>> EdgeSlopesField) SummarizePulledEdgeSlopes(
            IReadOnlyList<RoofEdgeSlope> orderedEdges)
        {
            if (orderedEdges == null || orderedEdges.Count == 0)
                return (null, null);

            var definingSlopes = new List<double>();
            bool hasNonSloping = false;
            foreach (var edge in orderedEdges)
            {
                if (edge.DefinesSlope && edge.SlopeDeg > 1e-6)
                    definingSlopes.Add(Math.Round(edge.SlopeDeg, 3));
                else
                    hasNonSloping = true;
            }

            if (definingSlopes.Count == 0)
                return (null, null);

            double firstDeg = definingSlopes[0];
            bool slopesDiffer = false;
            for (int i = 1; i < definingSlopes.Count; i++)
            {
                if (Math.Abs(definingSlopes[i] - firstDeg) > 1e-3)
                {
                    slopesDiffer = true;
                    break;
                }
            }

            if (!hasNonSloping && !slopesDiffer)
                return (firstDeg, null);

            var list = new List<Dictionary<string, object>>(orderedEdges.Count);
            foreach (var edge in orderedEdges)
            {
                if (edge.DefinesSlope && edge.SlopeDeg > 1e-6)
                {
                    list.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["defines_slope"] = true,
                        ["slope_deg"] = Math.Round(edge.SlopeDeg, 3)
                    });
                }
                else
                {
                    list.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["defines_slope"] = false
                    });
                }
            }

            return (firstDeg, list);
        }
    }

    /// <summary>
    /// Slab and roof builders: floors, ceilings, footprint roofs, per-edge slopes, and in-place sketch updates.
    /// </summary>
    internal static partial class BimBuilder
    {
        private static BimApplyItemResult UpsertFloor(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var floorType = ResolveFloorType(b, JsonCodec.GetString(el, "type_name"), syncKey);
            double offsetFt = b.Ctx.ToFeet(GetDouble(el, "offset", 0.0));
            bool structural = JsonCodec.GetBool(el, "structural", false);

            var loops = BuildLoopsWithOpenings(b, el);

            var levelId = level.Id;
            var floorTypeId = floorType.Id;

            bool recreated = false;
            if (existing?.Element is Floor existingFloor)
            {
                var floorId = existingFloor.Id;
                var sketchId = existingFloor.SketchId;

                if (b.TxContext != null && sketchId != null && sketchId != ElementId.InvalidElementId)
                {
                    bool sketchOk = b.TxContext.RunOutsideTransaction(() =>
                        TryUpdateSketchInPlace(b.Doc, sketchId, loops, syncKey, b.Warnings));

                    if (sketchOk)
                    {
                        var updatedFloor = b.Doc.GetElement(floorId) as Floor;
                        if (updatedFloor != null)
                        {
                            if (updatedFloor.GetTypeId() != floorTypeId)
                                updatedFloor.ChangeTypeId(floorTypeId);
                            var lvlParam = updatedFloor.get_Parameter(BuiltInParameter.LEVEL_PARAM);
                            if (lvlParam != null && !lvlParam.IsReadOnly && updatedFloor.LevelId != levelId)
                                lvlParam.Set(levelId);
                            updatedFloor.get_Parameter(BuiltInParameter.FLOOR_HEIGHTABOVELEVEL_PARAM)?.Set(offsetFt);
                            updatedFloor.get_Parameter(BuiltInParameter.FLOOR_PARAM_IS_STRUCTURAL)?.Set(structural ? 1 : 0);
                            RoomBoundingHelper.TryApplyToElement(updatedFloor, el);
                            return new BimApplyItemResult { Element = updatedFloor, Action = "updated_in_place" };
                        }
                    }
                }

                if (b.Doc.GetElement(floorId) != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, floorId, syncKey);
                    b.Doc.Delete(floorId);
                }
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            var created = Floor.Create(b.Doc, loops, floorTypeId, levelId);
            created.get_Parameter(BuiltInParameter.FLOOR_HEIGHTABOVELEVEL_PARAM)?.Set(offsetFt);
            created.get_Parameter(BuiltInParameter.FLOOR_PARAM_IS_STRUCTURAL)?.Set(structural ? 1 : 0);
            RoomBoundingHelper.TryApplyToElement(created, el);

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private static BimApplyItemResult UpsertCeiling(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var ceilingType = ResolveCeilingType(b, JsonCodec.GetString(el, "type_name"), syncKey);
            double offsetFt = b.Ctx.ToFeet(GetDouble(el, "offset", 2700.0));

            var loops = BuildLoopsWithOpenings(b, el);

            var levelId = level.Id;
            var ceilingTypeId = ceilingType.Id;

            bool recreated = false;
            if (existing?.Element is Ceiling existingCeiling)
            {
                var ceilingId = existingCeiling.Id;
                var sketchId = existingCeiling.SketchId;

                if (b.TxContext != null && sketchId != null && sketchId != ElementId.InvalidElementId)
                {
                    bool sketchOk = b.TxContext.RunOutsideTransaction(() =>
                        TryUpdateSketchInPlace(b.Doc, sketchId, loops, syncKey, b.Warnings));

                    if (sketchOk)
                    {
                        var updatedCeiling = b.Doc.GetElement(ceilingId) as Ceiling;
                        if (updatedCeiling != null)
                        {
                            if (updatedCeiling.GetTypeId() != ceilingTypeId)
                                updatedCeiling.ChangeTypeId(ceilingTypeId);
                            var lvlParam = updatedCeiling.get_Parameter(BuiltInParameter.LEVEL_PARAM);
                            if (lvlParam != null && !lvlParam.IsReadOnly && updatedCeiling.LevelId != levelId)
                                lvlParam.Set(levelId);
                            updatedCeiling.get_Parameter(BuiltInParameter.CEILING_HEIGHTABOVELEVEL_PARAM)?.Set(offsetFt);
                            RoomBoundingHelper.TryApplyToElement(updatedCeiling, el);
                            return new BimApplyItemResult { Element = updatedCeiling, Action = "updated_in_place" };
                        }
                    }
                }

                if (b.Doc.GetElement(ceilingId) != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, ceilingId, syncKey);
                    b.Doc.Delete(ceilingId);
                }
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            var created = Ceiling.Create(b.Doc, loops, ceilingTypeId, levelId);
            created.get_Parameter(BuiltInParameter.CEILING_HEIGHTABOVELEVEL_PARAM)?.Set(offsetFt);
            RoomBoundingHelper.TryApplyToElement(created, el);

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        internal static RoofEdgeSegment2d ToRoofEdgeSegment2d(Curve c)
        {
            if (c == null)
                return new RoofEdgeSegment2d(0.0, 0.0, 0.0, 0.0, 0.0);
            try
            {
                var mid = c.Evaluate(0.5, true);
                var deriv = c.ComputeDerivatives(0.5, true);
                var tan = deriv?.BasisX;
                if (tan == null || (Math.Abs(tan.X) < 1e-9 && Math.Abs(tan.Y) < 1e-9))
                {
                    var p0 = c.GetEndPoint(0);
                    var p1 = c.GetEndPoint(1);
                    return RoofEdgeSegment2d.FromEndpoints(p0.X, p0.Y, p1.X, p1.Y);
                }
                return new RoofEdgeSegment2d(mid.X, mid.Y, tan.X, tan.Y, c.Length);
            }
            catch
            {
                try
                {
                    var p0 = c.GetEndPoint(0);
                    var p1 = c.GetEndPoint(1);
                    return RoofEdgeSegment2d.FromEndpoints(p0.X, p0.Y, p1.X, p1.Y);
                }
                catch
                {
                    return new RoofEdgeSegment2d(0.0, 0.0, 0.0, 0.0, 0.0);
                }
            }
        }

        private static void ApplyRoofEdgeSlopes(
            FootPrintRoof roof,
            IReadOnlyList<ModelCurve> createdCurves,
            IReadOnlyList<RoofEdgeSegment2d> boundarySegments,
            IReadOnlyList<RoofEdgeSlope> edgeSlopes,
            string syncKey,
            List<Dictionary<string, object>> warnings)
        {
            if (roof == null || createdCurves == null || createdCurves.Count == 0 || edgeSlopes == null || edgeSlopes.Count == 0)
                return;

            var createdSegments = new List<RoofEdgeSegment2d>(createdCurves.Count);
            foreach (var mc in createdCurves)
                createdSegments.Add(ToRoofEdgeSegment2d(mc?.GeometryCurve));

            int[] matched = RoofSlopeHelper.MatchCurvesToBoundaryEdges(createdSegments, boundarySegments);
            for (int i = 0; i < createdCurves.Count; i++)
            {
                var mc = createdCurves[i];
                if (mc == null) continue;
                int bIdx = (matched[i] >= 0 && matched[i] < edgeSlopes.Count)
                    ? matched[i]
                    : (i % edgeSlopes.Count);
                var es = edgeSlopes[bIdx];
                try
                {
                    roof.set_DefinesSlope(mc, es.DefinesSlope);
                    if (es.DefinesSlope)
                        roof.set_SlopeAngle(mc, es.SlopeTan);
                }
                catch (Exception ex)
                {
                    warnings?.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "roof_slope",
                        ["severity"] = "warning",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Failed setting roof edge #{bIdx} slope (defines_slope={es.DefinesSlope}, deg={es.SlopeDeg}): {ex.Message}"
                    });
                }
            }
        }

        private static BimApplyItemResult UpsertRoof(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var roofType = ResolveRoofType(b, JsonCodec.GetString(el, "type_name"), syncKey);

            if (RoofExtrusionHelper.HasExtrusion(el))
                return UpsertExtrusionRoof(b, el, existing, level, roofType, syncKey);

            double offsetFt = b.Ctx.ToFeet(GetDouble(el, "offset", 0.0));

            var loops = BuildLoopsWithOpenings(b, el);
            var boundarySegments = new List<RoofEdgeSegment2d>();
            foreach (var c in loops[0])
                boundarySegments.Add(ToRoofEdgeSegment2d(c));
            var edgeSlopes = RoofSlopeHelper.ResolveEdgeSlopes(el, boundarySegments.Count);

            var levelId = level.Id;
            var roofTypeId = roofType.Id;

            bool recreated = false;
            if (existing?.Element is FootPrintRoof existingRoof)
            {
                var roofId = existingRoof.Id;
                ElementId roofSketchId = existingRoof
                    .GetDependentElements(new ElementClassFilter(typeof(Sketch)))
                    .FirstOrDefault();

                if (b.TxContext != null && roofSketchId != null && roofSketchId != ElementId.InvalidElementId)
                {
                    var outerOnly = new List<CurveLoop> { loops[0] };
                    bool sketchOk = b.TxContext.RunOutsideTransaction(() =>
                        TryUpdateSketchInPlace(b.Doc, roofSketchId, outerOnly, syncKey, b.Warnings, createdCurves =>
                        {
                            var roofInScope = b.Doc.GetElement(roofId) as FootPrintRoof;
                            if (roofInScope == null) return;
                            ApplyRoofEdgeSlopes(roofInScope, createdCurves, boundarySegments, edgeSlopes, syncKey, b.Warnings);
                        }));

                    if (sketchOk)
                    {
                        var updatedRoof = b.Doc.GetElement(roofId) as FootPrintRoof;
                        if (updatedRoof != null)
                        {
                            // Remove stale untracked inline openings before re-cutting current openings[]
                            var staleOpenings = updatedRoof
                                .GetDependentElements(new ElementClassFilter(typeof(Opening)))
                                .Where(oid =>
                                {
                                    var opEl = b.Doc.GetElement(oid);
                                    return opEl != null && ElementTracker.TryRead(opEl) == null;
                                })
                                .ToList();
                            if (staleOpenings.Count > 0)
                            {
                                try { b.Doc.Delete(staleOpenings); } catch { }
                            }

                            if (updatedRoof.GetTypeId() != roofTypeId)
                                updatedRoof.ChangeTypeId(roofTypeId);
                            var lvlParam = updatedRoof.get_Parameter(BuiltInParameter.ROOF_BASE_LEVEL_PARAM)
                                ?? updatedRoof.get_Parameter(BuiltInParameter.ROOF_CONSTRAINT_LEVEL_PARAM);
                            if (lvlParam != null && !lvlParam.IsReadOnly && updatedRoof.LevelId != levelId)
                                lvlParam.Set(levelId);
                            updatedRoof.get_Parameter(BuiltInParameter.ROOF_LEVEL_OFFSET_PARAM)?.Set(offsetFt);
                            RoomBoundingHelper.TryApplyToElement(updatedRoof, el);

                            CutRoofOpenings(b, updatedRoof, loops, syncKey);
                            return new BimApplyItemResult { Element = updatedRoof, Action = "updated_in_place" };
                        }
                    }
                }

                if (b.Doc.GetElement(roofId) != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, roofId, syncKey);
                    b.Doc.Delete(roofId);
                }
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            var curveArray = new CurveArray();
            foreach (var c in loops[0])
                curveArray.Append(c);

            var freshLevel = b.Doc.GetElement(levelId) as Level ?? level;
            var freshRoofType = b.Doc.GetElement(roofTypeId) as RoofType ?? roofType;
            ModelCurveArray mapping = new ModelCurveArray();
            var created = b.Doc.Create.NewFootPrintRoof(curveArray, freshLevel, freshRoofType, out mapping);
            created.get_Parameter(BuiltInParameter.ROOF_LEVEL_OFFSET_PARAM)?.Set(offsetFt);
            RoomBoundingHelper.TryApplyToElement(created, el);

            if (mapping != null)
            {
                var createdCurves = new List<ModelCurve>();
                foreach (ModelCurve mc in mapping)
                {
                    if (mc != null)
                        createdCurves.Add(mc);
                }
                ApplyRoofEdgeSlopes(created, createdCurves, boundarySegments, edgeSlopes, syncKey, b.Warnings);
            }

            CutRoofOpenings(b, created, loops, syncKey);

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private static ViewPlan ResolvePlanViewForReferencePlane(Document doc, Level preferredLevel)
        {
            if (doc.ActiveView is ViewPlan activePlan && !activePlan.IsTemplate)
                return activePlan;

            var plans = new FilteredElementCollector(doc)
                .OfClass(typeof(ViewPlan))
                .Cast<ViewPlan>()
                .Where(v => !v.IsTemplate && (v.ViewType == ViewType.FloorPlan || v.ViewType == ViewType.CeilingPlan))
                .ToList();

            if (preferredLevel != null)
            {
                var matching = plans.FirstOrDefault(v => v.GenLevel != null && v.GenLevel.Id == preferredLevel.Id);
                if (matching != null)
                    return matching;
            }
            if (plans.Count > 0)
                return plans[0];

            var floorPlanVft = new FilteredElementCollector(doc)
                .OfClass(typeof(ViewFamilyType))
                .Cast<ViewFamilyType>()
                .FirstOrDefault(vft => vft.ViewFamily == ViewFamily.FloorPlan);

            if (floorPlanVft != null && preferredLevel != null)
                return ViewPlan.Create(doc, floorPlanVft.Id, preferredLevel.Id);

            return null;
        }

        private static BimApplyItemResult UpsertExtrusionRoof(
            BimBuildContext b,
            Dictionary<string, object> el,
            TrackRecord existing,
            Level level,
            RoofType roofType,
            string syncKey)
        {
            if (!RoofExtrusionHelper.TryParse(el, out var spec, out var parseErr))
            {
                throw new BimmuxException(
                    "INVALID_ROOF_EXTRUSION",
                    $"Extrusion roof '{syncKey}' has invalid geometry: {parseErr}",
                    hint: "Provide valid extrusion { origin, normal, extrusion_start, extrusion_end, profile }.",
                    retryable: false,
                    field: "extrusion");
            }

            if (!RoofExtrusionHelper.TryValidateForRevit(spec, out var revitErrCode, out var revitErr, out var revitHint))
            {
                throw new BimmuxException(
                    revitErrCode,
                    $"Extrusion roof '{syncKey}' cannot be built with Revit NewExtrusionRoof: {revitErr}",
                    hint: revitHint,
                    retryable: false,
                    field: "extrusion");
            }

            bool recreated = false;
            if (existing?.Element != null)
            {
                WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            string refPlaneName = RoofExtrusionHelper.BuildReferencePlaneName(syncKey);
            var staleRefPlaneIds = b.GetBimmuxRoofRefPlaneIds(refPlaneName);
            if (staleRefPlaneIds.Count > 0)
            {
                try
                {
                    b.Doc.Delete(staleRefPlaneIds);
                    b.RemoveBimmuxRoofRefPlaneIds(refPlaneName, staleRefPlaneIds);
                }
                catch
                {
                    b.InvalidateBimmuxRoofRefPlaneCache();
                }
            }

            var planView = ResolvePlanViewForReferencePlane(b.Doc, level);
            if (planView == null)
            {
                throw new BimmuxException(
                    "NO_PLAN_VIEW_FOR_REF_PLANE",
                    $"Cannot create vertical ReferencePlane for extrusion roof '{syncKey}': no non-template FloorPlan view exists in the document.",
                    hint: "Create at least one Floor Plan view in the Revit document.",
                    retryable: false,
                    field: "extrusion");
            }

            double padUnits = string.Equals(b.Ctx.Units, "m", StringComparison.OrdinalIgnoreCase) ? 1.0 : 1000.0;
            var (bubbleIr, freeIr) = RoofExtrusionHelper.ComputeReferencePlaneEndpoints(spec, padUnits);
            var bubbleFt = b.Ctx.ToRevitXyz(bubbleIr.X, bubbleIr.Y, bubbleIr.Z);
            var freeFt = b.Ctx.ToRevitXyz(freeIr.X, freeIr.Y, freeIr.Z);

            var refPlane = b.Doc.Create.NewReferencePlane(bubbleFt, freeFt, XYZ.BasisZ, planView);
            if (refPlane == null)
            {
                throw new BimmuxException(
                    "REF_PLANE_CREATE_FAILED",
                    $"Revit failed to create a ReferencePlane for extrusion roof '{syncKey}'.",
                    retryable: false,
                    field: "extrusion");
            }

            bool roofCreated = false;
            try
            {
                try { refPlane.Name = refPlaneName; } catch { }

                var plane = refPlane.GetPlane();
                var expectedNormalFt = b.Ctx.ToRevitVector(new List<object> { spec.Normal.X, spec.Normal.Y, spec.Normal.Z });
                double normalDot = refPlane.Normal.DotProduct(expectedNormalFt);
                if (Math.Abs(normalDot) < 0.999)
                {
                    throw new BimmuxException(
                        "UNSUPPORTED_ROOF_EXTRUSION_NORMAL",
                        $"Extrusion roof '{syncKey}' normal is not perpendicular to the created vertical ReferencePlane (|dot|={Math.Abs(normalDot):F4} < 0.999).",
                        hint: "Ensure extrusion.normal is a horizontal unit vector [nx, ny, 0] orthogonal to the profile plane.",
                        retryable: false,
                        field: "extrusion.normal");
                }
                var (startFt, endFt) = RoofExtrusionHelper.AlignExtrusionRange(
                    b.Ctx.ToFeet(spec.ExtrusionStart),
                    b.Ctx.ToFeet(spec.ExtrusionEnd),
                    normalDot);

                var curveArray = new CurveArray();
                foreach (var cspec in spec.Profile)
                {
                    var p0 = b.Ctx.ToRevitXyz(cspec.Start.X, cspec.Start.Y, cspec.Start.Z);
                    var p1 = b.Ctx.ToRevitXyz(cspec.End.X, cspec.End.Y, cspec.End.Z);
                    if (p0.DistanceTo(p1) <= b.ShortCurveTol)
                    {
                        throw new BimmuxException(
                            "SHORT_CURVE",
                            $"Extrusion roof '{syncKey}' contains a profile curve shorter than Revit short-curve tolerance.",
                            retryable: false,
                            field: "extrusion.profile");
                    }

                    Curve rawCurve = (cspec.Kind == RoofExtrusionCurveKind.Arc && cspec.Mid.HasValue)
                        ? Arc.Create(p0, p1, b.Ctx.ToRevitXyz(cspec.Mid.Value.X, cspec.Mid.Value.Y, cspec.Mid.Value.Z))
                        : (Curve)Line.CreateBound(p0, p1);

                    curveArray.Append(ProjectCurveOntoPlane(rawCurve, plane, b.ShortCurveTol));
                }

                var created = b.Doc.Create.NewExtrusionRoof(curveArray, refPlane, level, roofType, startFt, endFt);
                if (created == null || !created.IsValidObject)
                {
                    throw new BimmuxException(
                        "EXTRUSION_ROOF_CREATE_FAILED",
                        $"Revit failed to create extrusion roof '{syncKey}' via Document.Create.NewExtrusionRoof.",
                        hint: "Verify the extrusion profile is a valid open curve chain on the vertical reference plane and extrusion_start != extrusion_end.",
                        retryable: false,
                        field: "extrusion");
                }

                roofCreated = true;
                b.RecordBimmuxRoofRefPlane(refPlaneName, refPlane.Id);
                RoomBoundingHelper.TryApplyToElement(created, el);

                return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
            }
            finally
            {
                if (!roofCreated && refPlane.IsValidObject)
                {
                    try { b.Doc.Delete(refPlane.Id); } catch { }
                }
            }
        }

        private static void CutRoofOpenings(BimBuildContext b, FootPrintRoof roof, IList<CurveLoop> loops, string syncKey)
        {
            if (roof == null || loops == null || loops.Count <= 1) return;
            b.Doc.Regenerate();
            for (int i = 1; i < loops.Count; i++)
            {
                try
                {
                    var opArr = new CurveArray();
                    foreach (var c in loops[i])
                        opArr.Append(c);
                    b.Doc.Create.NewOpening(roof, opArr, true);
                }
                catch (Exception ex)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "roof_opening",
                        ["severity"] = "warning",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Failed cutting roof opening #{i}: {ex.Message}"
                    });
                }
            }
        }

        private static bool TryUpdateSketchInPlace(
            Document doc,
            ElementId sketchId,
            IList<CurveLoop> loops,
            string syncKey,
            List<Dictionary<string, object>> warnings,
            Action<List<ModelCurve>> onCurvesCreated = null)
        {
            if (sketchId == null || sketchId == ElementId.InvalidElementId)
                return false;
            if (loops == null || loops.Count == 0)
                return false;

            using (var scope = new SketchEditScope(doc, "bimmux edit sketch"))
            {
                if (!scope.IsPermitted)
                {
                    AddSketchWarning(warnings, syncKey, "SketchEditScope is not permitted in current document state; falling back to recreate.");
                    return false;
                }

                if (!scope.IsSketchEditingSupported(sketchId))
                {
                    AddSketchWarning(warnings, syncKey, $"Sketch editing is not supported for sketch {sketchId.Value}; falling back to recreate.");
                    return false;
                }

                try
                {
                    scope.Start(sketchId);

                    var sketch = doc.GetElement(sketchId) as Sketch;
                    var sketchPlane = sketch?.SketchPlane;
                    if (sketch == null || sketchPlane == null)
                    {
                        if (scope.IsActive) scope.Cancel();
                        AddSketchWarning(warnings, syncKey, $"Sketch {sketchId.Value} or its SketchPlane is missing; falling back to recreate.");
                        return false;
                    }

                    var plane = sketchPlane.GetPlane();
                    double shortTol = doc.Application.ShortCurveTolerance;
                    var createdModelCurves = new List<ModelCurve>();

                    using (var stx = new Transaction(doc, "bimmux update sketch curves"))
                    {
                        var txPrep = new BimmuxFailuresPreprocessor(false);
                        var txOpts = stx.GetFailureHandlingOptions();
                        txOpts.SetFailuresPreprocessor(txPrep);
                        txOpts.SetClearAfterRollback(true);
                        stx.SetFailureHandlingOptions(txOpts);

                        stx.Start();

                        // Delete only existing sketch ModelCurve elements (preserve ReferencePlanes, Dimensions, SketchPlane)
                        var oldCurveIds = new List<ElementId>();
                        foreach (var eid in sketch.GetAllElements())
                        {
                            var elem = doc.GetElement(eid);
                            if (elem is ModelCurve mc && !mc.IsReferenceLine)
                                oldCurveIds.Add(eid);
                        }

                        if (oldCurveIds.Count > 0)
                            doc.Delete(oldCurveIds);

                        foreach (var loop in loops)
                        {
                            foreach (Curve c in loop)
                            {
                                var planarCurve = ProjectCurveOntoPlane(c, plane, shortTol);
                                var mc = doc.Create.NewModelCurve(planarCurve, sketchPlane);
                                if (mc != null)
                                    createdModelCurves.Add(mc);
                            }
                        }

                        onCurvesCreated?.Invoke(createdModelCurves);

                        var txStatus = stx.Commit();
                        if (txPrep.CapturedWarnings.Count > 0)
                            warnings.AddRange(txPrep.CapturedWarnings);

                        if (txStatus != TransactionStatus.Committed)
                        {
                            if (scope.IsActive) scope.Cancel();
                            AddSketchWarning(warnings, syncKey, $"Inner sketch transaction finished with status '{txStatus}'; falling back to recreate.");
                            return false;
                        }
                    }

                    var commitPrep = new BimmuxFailuresPreprocessor(false);
                    scope.Commit(commitPrep);
                    if (commitPrep.CapturedWarnings.Count > 0)
                        warnings.AddRange(commitPrep.CapturedWarnings);

                    if (scope.IsActive)
                    {
                        scope.Cancel();
                        AddSketchWarning(warnings, syncKey, "SketchEditScope remained active after Commit; cancelled and falling back to recreate.");
                        return false;
                    }

                    return true;
                }
                catch (Exception ex)
                {
                    try
                    {
                        if (scope.IsActive)
                            scope.Cancel();
                    }
                    catch { }

                    AddSketchWarning(warnings, syncKey, $"SketchEditScope update failed ({ex.Message}); falling back to recreate.");
                    return false;
                }
            }
        }

        private static Curve ProjectCurveOntoPlane(Curve c, Plane plane, double shortCurveTol)
        {
            var n = plane.Normal;
            var orig = plane.Origin;
            var p0 = c.GetEndPoint(0);
            var p1 = c.GetEndPoint(1);
            var pMid = c.Evaluate(0.5, true);

            double d0 = (p0 - orig).DotProduct(n);
            double d1 = (p1 - orig).DotProduct(n);
            double dMid = (pMid - orig).DotProduct(n);

            if (Math.Abs(d0) < 1e-6 && Math.Abs(d1) < 1e-6 && Math.Abs(dMid) < 1e-6)
                return c;

            // Curve is parallel to sketch plane: pure normal translation preserves exact geometry
            if (Math.Abs(d0 - d1) < 1e-6 && Math.Abs(d0 - dMid) < 1e-6)
                return c.CreateTransformed(Transform.CreateTranslation(n.Multiply(-d0)));

            XYZ ProjectPt(XYZ pt) => pt - n.Multiply((pt - orig).DotProduct(n));

            if (c is Line)
            {
                var q0 = ProjectPt(p0);
                var q1 = ProjectPt(p1);
                if (q0.DistanceTo(q1) <= shortCurveTol)
                    throw new InvalidOperationException("Projected sketch line is shorter than Revit short-curve tolerance.");
                return Line.CreateBound(q0, q1);
            }

            if (c is Arc)
            {
                return Arc.Create(ProjectPt(p0), ProjectPt(p1), ProjectPt(pMid));
            }

            if (c is NurbSpline nurbs)
            {
                var pts = new List<XYZ>(nurbs.CtrlPoints.Count);
                foreach (var cp in nurbs.CtrlPoints)
                    pts.Add(ProjectPt(cp));

                var knots = new List<double>();
                foreach (double k in nurbs.Knots)
                    knots.Add(k);

                var weights = new List<double>();
                foreach (double w in nurbs.Weights)
                    weights.Add(w);

                return NurbSpline.CreateCurve(nurbs.Degree, knots, pts, weights);
            }

            return c.CreateTransformed(Transform.CreateTranslation(n.Multiply(-d0)));
        }

        private static void AddSketchWarning(List<Dictionary<string, object>> warnings, string syncKey, string message)
        {
            warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "sketch_edit_scope",
                ["severity"] = "warning",
                ["sync_key"] = syncKey,
                ["message"] = message
            });
        }

        private static IList<CurveLoop> BuildLoopsWithOpenings(BimBuildContext b, Dictionary<string, object> el)
        {
            var loops = new List<CurveLoop>
            {
                GeometryConverter.ToRevitCurveLoop(GeometryConverter.GetList(el, "boundary"), b.Ctx, b.ShortCurveTol)
            };

            if (el.TryGetValue("openings", out var opObj) && opObj is IList<object> openings)
            {
                foreach (var op in openings)
                {
                    if (op is IList<object> opLoop)
                        loops.Add(GeometryConverter.ToRevitCurveLoop(opLoop, b.Ctx, b.ShortCurveTol));
                }
            }
            return loops;
        }
    }
}
