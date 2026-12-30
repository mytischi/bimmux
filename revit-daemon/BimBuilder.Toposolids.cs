using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Toposolid builders and SlabShapeEditor vertex/split-line helpers.
    /// </summary>
    internal static partial class BimBuilder
    {
        internal const double ToposolidVertexSnapTolFt = 1.0 / 304.8; // 1.0 mm matching bimmux-geom SNAP_TOL_MM

        /// <summary>
        /// Pure-managed extractor for toposolid opening curve lists.
        /// Accepts either bare curve loops (<c>[curve, ...]</c>) or wrapper objects (<c>{"boundary": [curve, ...]}</c>).
        /// </summary>
        internal static List<IList<object>> ExtractToposolidOpeningLoopsRaw(Dictionary<string, object> el)
        {
            var result = new List<IList<object>>();
            if (el == null || !el.TryGetValue("openings", out var opObj) || !(opObj is IList<object> openings))
                return result;

            foreach (var op in openings)
            {
                if (op is IList<object> opLoop && opLoop.Count > 0)
                {
                    result.Add(opLoop);
                }
                else if (op is Dictionary<string, object> opDict &&
                    opDict.TryGetValue("boundary", out var bObj) &&
                    bObj is IList<object> bLoop &&
                    bLoop.Count > 0)
                {
                    result.Add(bLoop);
                }
            }
            return result;
        }

        /// <summary>
        /// Pure-managed extractor for toposolid split lines (pairs of XY points in document units).
        /// Reads <c>split_lines</c> first, falling back to <c>extensions.bimcraft_split_lines</c>.
        /// </summary>
        internal static List<((double X, double Y) Start, (double X, double Y) End)> ExtractToposolidSplitLinesRaw(
            Dictionary<string, object> el)
        {
            var result = new List<((double X, double Y) Start, (double X, double Y) End)>();
            if (el == null)
                return result;

            IList<object> rawLines = null;
            if (el.TryGetValue("split_lines", out var slObj) && slObj is IList<object> slList)
                rawLines = slList;
            else if (el.TryGetValue("extensions", out var extObj) && extObj is Dictionary<string, object> extMap &&
                extMap.TryGetValue("bimcraft_split_lines", out var extSlObj) && extSlObj is IList<object> extSlList)
                rawLines = extSlList;

            if (rawLines == null)
                return result;

            bool TryReadXy(object obj, out (double X, double Y) pt)
            {
                pt = (0.0, 0.0);
                if (!(obj is IList<object> arr) || arr.Count < 2)
                    return false;
                try
                {
                    double x = Convert.ToDouble(arr[0], System.Globalization.CultureInfo.InvariantCulture);
                    double y = Convert.ToDouble(arr[1], System.Globalization.CultureInfo.InvariantCulture);
                    if (double.IsNaN(x) || double.IsInfinity(x) || double.IsNaN(y) || double.IsInfinity(y))
                        return false;
                    pt = (x, y);
                    return true;
                }
                catch
                {
                    return false;
                }
            }

            foreach (var item in rawLines)
            {
                if (!(item is IList<object> pair) || pair.Count != 2)
                    continue;
                if (!TryReadXy(pair[0], out var a) || !TryReadXy(pair[1], out var b))
                    continue;
                double dx = b.X - a.X;
                double dy = b.Y - a.Y;
                if (Math.Sqrt(dx * dx + dy * dy) <= 1e-6)
                    continue;
                result.Add((a, b));
            }
            return result;
        }

        /// <summary>
        /// Pure-managed XY deduplicator for toposolid elevation points (keeps the first point within <paramref name="xyTol"/>).
        /// </summary>
        internal static List<(double X, double Y, double Z)> DeduplicatePointsXy(
            IReadOnlyList<(double X, double Y, double Z)> points,
            double xyTol = ToposolidVertexSnapTolFt)
        {
            var result = new List<(double X, double Y, double Z)>();
            if (points == null)
                return result;

            double tolSq = xyTol * xyTol;
            foreach (var p in points)
            {
                if (double.IsNaN(p.X) || double.IsInfinity(p.X) ||
                    double.IsNaN(p.Y) || double.IsInfinity(p.Y) ||
                    double.IsNaN(p.Z) || double.IsInfinity(p.Z))
                    continue;

                bool dup = false;
                for (int i = 0; i < result.Count; i++)
                {
                    double dx = p.X - result[i].X;
                    double dy = p.Y - result[i].Y;
                    if (dx * dx + dy * dy <= tolSq)
                    {
                        dup = true;
                        break;
                    }
                }
                if (!dup)
                    result.Add(p);
            }
            return result;
        }

        /// <summary>
        /// Pure-managed nearest-XY index lookup within <paramref name="xyTol"/>. Returns -1 when no point matches.
        /// </summary>
        internal static int FindNearestPointXyIndex(
            IReadOnlyList<(double X, double Y, double Z)> points,
            double x,
            double y,
            double xyTol = ToposolidVertexSnapTolFt)
        {
            if (points == null || points.Count == 0)
                return -1;

            int bestIdx = -1;
            double bestDistSq = xyTol * xyTol;
            for (int i = 0; i < points.Count; i++)
            {
                double dx = points[i].X - x;
                double dy = points[i].Y - y;
                double dSq = dx * dx + dy * dy;
                if (dSq <= bestDistSq)
                {
                    bestDistSq = dSq;
                    bestIdx = i;
                }
            }
            return bestIdx;
        }

        /// <summary>
        /// Pure-managed vertex offset delta from the vertex's current absolute Z to its absolute IR target Z.
        /// Keeps <c>points</c> absolute so a non-zero <c>offset</c> is never added twice.
        /// </summary>
        internal static double ComputeToposolidVertexOffsetDeltaFt(double targetAbsZFt, double currentAbsZFt) =>
            targetAbsZFt - currentAbsZFt;

        /// <summary>
        /// Pure-managed check for whether a pulled toposolid's slab shape was edited and should emit <c>points</c>.
        /// </summary>
        internal static bool ShouldEmitPulledToposolidPoints(
            IReadOnlyList<(double X, double Y, double Z)> verticesFt,
            double flatZFt,
            bool hasNonCornerVertex,
            bool hasUserSplitLines,
            double zTolFt = 1e-4)
        {
            if (verticesFt == null || verticesFt.Count == 0)
                return false;
            if (hasNonCornerVertex || hasUserSplitLines)
                return true;
            for (int i = 0; i < verticesFt.Count; i++)
            {
                if (Math.Abs(verticesFt[i].Z - flatZFt) > zTolFt)
                    return true;
            }
            return false;
        }

        /// <summary>
        /// Pure-managed deduplication and deterministic ordering of pulled user-drawn split lines.
        /// </summary>
        internal static List<((double X, double Y) Start, (double X, double Y) End)> CanonicalizePulledSplitLines(
            IReadOnlyList<((double X, double Y) Start, (double X, double Y) End)> lines,
            double tol = 1e-4)
        {
            var result = new List<((double X, double Y) Start, (double X, double Y) End)>();
            if (lines == null)
                return result;

            double tolSq = tol * tol;
            foreach (var raw in lines)
            {
                var a = raw.Start;
                var b = raw.End;
                double lenSq = (b.X - a.X) * (b.X - a.X) + (b.Y - a.Y) * (b.Y - a.Y);
                if (lenSq <= tolSq)
                    continue;

                if (b.X < a.X - tol || (Math.Abs(b.X - a.X) <= tol && b.Y < a.Y - tol))
                {
                    var tmp = a;
                    a = b;
                    b = tmp;
                }

                bool dup = false;
                for (int i = 0; i < result.Count; i++)
                {
                    var ex = result[i];
                    double d0 = (ex.Start.X - a.X) * (ex.Start.X - a.X) + (ex.Start.Y - a.Y) * (ex.Start.Y - a.Y);
                    double d1 = (ex.End.X - b.X) * (ex.End.X - b.X) + (ex.End.Y - b.Y) * (ex.End.Y - b.Y);
                    if (d0 <= tolSq && d1 <= tolSq)
                    {
                        dup = true;
                        break;
                    }
                }
                if (!dup)
                    result.Add((a, b));
            }

            result.Sort((p, q) =>
            {
                int cmp = p.Start.X.CompareTo(q.Start.X);
                if (cmp != 0) return cmp;
                cmp = p.Start.Y.CompareTo(q.Start.Y);
                if (cmp != 0) return cmp;
                cmp = p.End.X.CompareTo(q.End.X);
                if (cmp != 0) return cmp;
                return p.End.Y.CompareTo(q.End.Y);
            });
            return result;
        }

        private static void AddToposolidWarning(BimBuildContext b, string syncKey, string message)
        {
            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "toposolid",
                ["severity"] = "warning",
                ["sync_key"] = syncKey,
                ["message"] = message
            });
        }

        private static SlabShapeVertex AddSlabShapePointCompat(SlabShapeEditor sse, XYZ pt)
        {
#if REVIT2024
            return sse.DrawPoint(pt);
#else
            return sse.AddPoint(pt);
#endif
        }

        private static bool TryAddSlabShapeSplitLineCompat(
            SlabShapeEditor sse,
            SlabShapeVertex startVertex,
            SlabShapeVertex endVertex)
        {
#if REVIT2024
            var creases = sse.DrawSplitLine(startVertex, endVertex);
            return creases != null && !creases.IsEmpty;
#else
            var creases = sse.AddSplitLine(startVertex, endVertex);
            return creases != null && creases.Count > 0;
#endif
        }

        private static double TrySampleToposolidTopFaceZ(Toposolid topo, double x, double y, double fallbackZFt)
        {
            try
            {
                var geom = topo.get_Geometry(new Options { DetailLevel = ViewDetailLevel.Fine });
                if (geom == null)
                    return fallbackZFt;

                var ray = Line.CreateBound(
                    new XYZ(x, y, fallbackZFt - 1000.0),
                    new XYZ(x, y, fallbackZFt + 1000.0));
                double bestZ = double.NegativeInfinity;

                foreach (GeometryObject obj in geom)
                {
                    if (!(obj is Solid solid) || solid.Faces.Size == 0)
                        continue;
                    foreach (Face face in solid.Faces)
                    {
                        if (face.Intersect(ray, out IntersectionResultArray results) == SetComparisonResult.Overlap && results != null)
                        {
                            for (int i = 0; i < results.Size; i++)
                            {
                                var pt = results.get_Item(i)?.XYZPoint;
                                if (pt != null && pt.Z > bestZ)
                                    bestZ = pt.Z;
                            }
                        }
                    }
                }

                return double.IsNegativeInfinity(bestZ) ? fallbackZFt : bestZ;
            }
            catch
            {
                return fallbackZFt;
            }
        }

        private static void ApplyToposolidOffsetAndShape(
            BimBuildContext b,
            Toposolid topo,
            Level level,
            double offsetFt,
            IReadOnlyList<XYZ> pointsFt,
            IReadOnlyList<(XYZ Start, XYZ End)> splitLinesFt,
            string syncKey)
        {
            var sse = topo.GetSlabShapeEditor();
            if (sse != null && sse.IsEnabled)
            {
                sse.ResetSlabShape();
                b.Doc.Regenerate();
            }

            var offParam = topo.get_Parameter(BuiltInParameter.TOPOSOLID_HEIGHTABOVELEVEL_PARAM);
            if (offParam != null && !offParam.IsReadOnly)
                offParam.Set(offsetFt);
            b.Doc.Regenerate();

            bool hasPoints = pointsFt != null && pointsFt.Count > 0;
            bool hasSplitLines = splitLinesFt != null && splitLinesFt.Count > 0;
            if (!hasPoints && !hasSplitLines)
                return;

            if (sse == null)
            {
                AddToposolidWarning(b, syncKey,
                    "Toposolid SlabShapeEditor is unavailable; elevation points and split lines were not applied.");
                return;
            }

            sse.Enable();
            b.Doc.Regenerate();

            List<SlabShapeVertex> ReadVertices()
            {
                var list = new List<SlabShapeVertex>();
                foreach (SlabShapeVertex v in sse.SlabShapeVertices)
                {
                    if (v != null && v.IsValidObject && v.VertexType != SlabShapeVertexType.Invalid)
                        list.Add(v);
                }
                return list;
            }

            var initialVerts = ReadVertices();
            double baseZFt = initialVerts.Count > 0
                ? initialVerts[0].Position.Z
                : (level.ProjectElevation + offsetFt);

            if (hasPoints)
            {
                var existingCoords = initialVerts.Select(v => (v.Position.X, v.Position.Y, v.Position.Z)).ToList();
                var flatToAdd = new List<XYZ>();
                foreach (var pt in pointsFt)
                {
                    if (FindNearestPointXyIndex(existingCoords, pt.X, pt.Y, ToposolidVertexSnapTolFt) < 0)
                        flatToAdd.Add(new XYZ(pt.X, pt.Y, baseZFt));
                }

                if (flatToAdd.Count > 0)
                {
                    bool batchOk = false;
                    try
                    {
                        sse.AddPoints(flatToAdd);
                        batchOk = true;
                    }
                    catch
                    {
                        batchOk = false;
                    }

                    if (!batchOk)
                    {
                        foreach (var fp in flatToAdd)
                        {
                            try
                            {
                                var added = AddSlabShapePointCompat(sse, fp);
                                if (added == null)
                                {
                                    AddToposolidWarning(b, syncKey,
                                        $"Toposolid point ({fp.X * 304.8:F1}, {fp.Y * 304.8:F1}) mm could not be added to the top surface.");
                                }
                            }
                            catch (Exception ex)
                            {
                                AddToposolidWarning(b, syncKey,
                                    $"Toposolid point ({fp.X * 304.8:F1}, {fp.Y * 304.8:F1}) mm failed: {ex.Message}");
                            }
                        }
                    }
                    b.Doc.Regenerate();
                }

                var targetCoords = pointsFt.Select(p => (p.X, p.Y, p.Z)).ToList();
                var allVerts = ReadVertices();
                foreach (var v in allVerts)
                {
                    int idx = FindNearestPointXyIndex(targetCoords, v.Position.X, v.Position.Y, ToposolidVertexSnapTolFt);
                    if (idx < 0)
                        continue;
                    double deltaFt = ComputeToposolidVertexOffsetDeltaFt(pointsFt[idx].Z, v.Position.Z);
                    if (Math.Abs(deltaFt) > 1e-5)
                    {
                        try
                        {
                            sse.ModifySubElement(v, deltaFt);
                        }
                        catch (Exception ex)
                        {
                            AddToposolidWarning(b, syncKey,
                                $"Toposolid vertex elevation update at ({v.Position.X * 304.8:F1}, {v.Position.Y * 304.8:F1}) mm failed: {ex.Message}");
                        }
                    }
                }
                b.Doc.Regenerate();
            }

            if (hasSplitLines)
            {
                bool EnsureSplitEndpointVertex(XYZ targetXy)
                {
                    var verts = ReadVertices();
                    var coords = verts.Select(v => (v.Position.X, v.Position.Y, v.Position.Z)).ToList();
                    if (FindNearestPointXyIndex(coords, targetXy.X, targetXy.Y, ToposolidVertexSnapTolFt) >= 0)
                        return true;

                    double sampleZ = TrySampleToposolidTopFaceZ(topo, targetXy.X, targetXy.Y, baseZFt);
                    var added = AddSlabShapePointCompat(sse, new XYZ(targetXy.X, targetXy.Y, sampleZ));
                    if (added == null)
                        return false;
                    b.Doc.Regenerate();
                    return true;
                }

                for (int i = 0; i < splitLinesFt.Count; i++)
                {
                    var (sPt, ePt) = splitLinesFt[i];
                    try
                    {
                        if (!EnsureSplitEndpointVertex(sPt) || !EnsureSplitEndpointVertex(ePt))
                        {
                            AddToposolidWarning(b, syncKey,
                                $"Toposolid split line #{i + 1} endpoints could not be placed on the top surface; keeping terrain.");
                            continue;
                        }

                        var verts = ReadVertices();
                        var coords = verts.Select(v => (v.Position.X, v.Position.Y, v.Position.Z)).ToList();
                        int sIdx = FindNearestPointXyIndex(coords, sPt.X, sPt.Y, ToposolidVertexSnapTolFt);
                        int eIdx = FindNearestPointXyIndex(coords, ePt.X, ePt.Y, ToposolidVertexSnapTolFt);
                        if (sIdx < 0 || eIdx < 0 || sIdx == eIdx)
                        {
                            AddToposolidWarning(b, syncKey,
                                $"Toposolid split line #{i + 1} did not resolve two distinct vertices; keeping terrain.");
                            continue;
                        }

                        if (!TryAddSlabShapeSplitLineCompat(sse, verts[sIdx], verts[eIdx]))
                        {
                            AddToposolidWarning(b, syncKey,
                                $"Toposolid split line #{i + 1} created no creases; keeping terrain.");
                        }
                        else
                        {
                            b.Doc.Regenerate();
                        }
                    }
                    catch (Exception ex)
                    {
                        AddToposolidWarning(b, syncKey,
                            $"Toposolid split line #{i + 1} failed ({ex.Message}); keeping terrain.");
                    }
                }
            }
        }

        private static BimApplyItemResult UpsertToposolid(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            double? thicknessMm = ResolveToposolidThicknessMm(el, b.Ctx.ToFeet(1.0) * 304.8);
            string materialName = JsonCodec.GetString(el, "material");
            var topoType = ResolveToposolidType(b, JsonCodec.GetString(el, "type_name"), thicknessMm, materialName, syncKey);
            double offsetFt = b.Ctx.ToFeet(GetDouble(el, "offset", 0.0));

            var outerLoop = GeometryConverter.ToRevitCurveLoop(GeometryConverter.GetList(el, "boundary"), b.Ctx, b.ShortCurveTol);
            var loops = new List<CurveLoop> { outerLoop };
            foreach (var opLoopRaw in ExtractToposolidOpeningLoopsRaw(el))
                loops.Add(GeometryConverter.ToRevitCurveLoop(opLoopRaw, b.Ctx, b.ShortCurveTol));

            var rawPointsFt = new List<(double X, double Y, double Z)>();
            if (el.TryGetValue("points", out var ptsObj) && ptsObj is IList<object> rawPts)
            {
                foreach (var p in rawPts)
                {
                    if (p is IList<object> pArr && pArr.Count == 3)
                    {
                        var xyz = b.Ctx.ToRevitXyz(pArr);
                        rawPointsFt.Add((xyz.X, xyz.Y, xyz.Z));
                    }
                }
            }
            var points = DeduplicatePointsXy(rawPointsFt, ToposolidVertexSnapTolFt)
                .Select(p => new XYZ(p.X, p.Y, p.Z))
                .ToList();

            var splitLines = ExtractToposolidSplitLinesRaw(el)
                .Select(pair => (
                    b.Ctx.ToRevitXyz(pair.Start.X, pair.Start.Y, 0.0),
                    b.Ctx.ToRevitXyz(pair.End.X, pair.End.Y, 0.0)))
                .ToList();

            IList<object> subDivs = (el.TryGetValue("sub_divisions", out var sdObj) && sdObj is IList<object> sdList && sdList.Count > 0)
                ? sdList
                : null;

            var levelId = level.Id;
            var topoTypeId = topoType.Id;

            bool recreated = false;
            if (existing?.Element is Toposolid oldTopo)
            {
                var topoId = oldTopo.Id;
                var sketchId = oldTopo.SketchId;

                if (subDivs == null && b.TxContext != null && sketchId != null && sketchId != ElementId.InvalidElementId)
                {
                    bool sketchOk = b.TxContext.RunOutsideTransaction(() =>
                        TryUpdateSketchInPlace(b.Doc, sketchId, loops, syncKey, b.Warnings));

                    if (sketchOk)
                    {
                        var updatedTopo = b.Doc.GetElement(topoId) as Toposolid;
                        if (updatedTopo != null)
                        {
                            try
                            {
                                if (updatedTopo.GetTypeId() != topoTypeId)
                                    updatedTopo.ChangeTypeId(topoTypeId);
                                var lvlParam = updatedTopo.get_Parameter(BuiltInParameter.LEVEL_PARAM);
                                if (lvlParam != null && !lvlParam.IsReadOnly && updatedTopo.LevelId != levelId)
                                    lvlParam.Set(levelId);

                                ApplyToposolidOffsetAndShape(b, updatedTopo, level, offsetFt, points, splitLines, syncKey);
                                return new BimApplyItemResult { Element = updatedTopo, Action = "updated_in_place" };
                            }
                            catch (Exception ex)
                            {
                                AddSketchWarning(b.Warnings, syncKey, $"Toposolid post-sketch update failed ({ex.Message}); falling back to recreate.");
                            }
                        }
                    }
                }

                if (b.Doc.GetElement(topoId) != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, topoId, syncKey);
                    b.Doc.Delete(topoId);
                }
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            Toposolid created = Toposolid.Create(b.Doc, loops, topoTypeId, levelId);
            ApplyToposolidOffsetAndShape(b, created, level, offsetFt, points, splitLines, syncKey);

            if (subDivs != null)
            {
                b.Doc.Regenerate();
                foreach (var sd in subDivs)
                {
                    if (!(sd is IList<object> sdCurves) || sdCurves.Count == 0) continue;
                    try
                    {
                        var sdLoop = GeometryConverter.ToRevitCurveLoop(sdCurves, b.Ctx, b.ShortCurveTol);
                        created.CreateSubDivision(b.Doc, new List<CurveLoop> { sdLoop });
                    }
                    catch (Exception ex)
                    {
                        AddToposolidWarning(b, syncKey, $"Toposolid Sub-Division failed: {ex.Message}");
                    }
                }
            }

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }
    }
}
