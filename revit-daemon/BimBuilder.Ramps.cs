using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Ramp builders (sloped-floor and DirectShape representations) and pure-managed ramp geometry/serialization helpers.
    /// </summary>
    internal static partial class BimBuilder
    {
        internal sealed class RampGeometrySpec
        {
            public List<((double X, double Y) Start, (double X, double Y) End)> BoundaryEdgesFt { get; set; } =
                new List<((double X, double Y) Start, (double X, double Y) End)>();
            public (double X, double Y) SlopeArrowTailFt { get; set; }
            public (double X, double Y) SlopeArrowHeadFt { get; set; }
            public double RunLengthFt { get; set; }
            public double RiseFt { get; set; }
            /// <summary>
            /// Tangent slope ratio (rise / run) required by Revit <c>Floor.Create(..., slopeArrow, slope)</c>.
            /// </summary>
            public double SlopeTan { get; set; }
            public double SlopeAngleRad { get; set; }
            public double BaseOffsetFt { get; set; }
        }

        internal static string SelectRampRepresentation(Dictionary<string, object> el)
        {
            if (el == null) return "sloped_floor";
            var explicitRep = (JsonCodec.GetString(el, "representation", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            if (explicitRep == "direct_shape") return "direct_shape";
            if (explicitRep == "sloped_floor") return "sloped_floor";

            if (el.TryGetValue("runs", out var runsObj) && runsObj is IList<object> runsList && runsList.Count > 1)
                return "direct_shape";
            if (el.TryGetValue("landings", out var landObj) && landObj is IList<object> landList && landList.Count > 0)
                return "direct_shape";
            if (el.TryGetValue("curve", out var curveObj) && curveObj is Dictionary<string, object> curveDict)
            {
                var cType = (JsonCodec.GetString(curveDict, "type", "line") ?? "line").Trim().ToLowerInvariant();
                if (cType != "line")
                    return "direct_shape";
            }

            return "sloped_floor";
        }

        /// <summary>
        /// Pure-managed ramp boundary and slope calculation.
        /// Computes the closed rectangular horizontal boundary from centerline <paramref name="curveStartFt"/> ->
        /// <paramref name="curveEndFt"/> and <paramref name="widthFt"/> (when no explicit boundary is provided),
        /// places the horizontal slope arrow tail on the lower boundary edge pointing upslope, and computes
        /// <see cref="RampGeometrySpec.SlopeTan"/> = <c>rise / run</c> (the exact tangent ratio expected by
        /// Revit's <c>Floor.Create(..., slopeArrow, slope)</c>).
        /// </summary>
        internal static RampGeometrySpec ComputeRampBoundaryAndSlope(
            (double X, double Y, double Z)? curveStartFt,
            (double X, double Y, double Z)? curveEndFt,
            double widthFt,
            double baseLevelElevFt,
            double baseOffsetFt,
            double? topLevelElevFt,
            double? explicitHeightFt,
            double? explicitSlopeTan,
            IReadOnlyList<(double X, double Y)> explicitBoundaryVerticesFt = null,
            ((double X, double Y) Tail, (double X, double Y) Head)? explicitSlopeArrowFt = null)
        {
            var spec = new RampGeometrySpec
            {
                BaseOffsetFt = baseOffsetFt
            };

            (double X, double Y) tail;
            (double X, double Y) head;
            double? curveDeltaZ = null;

            if (explicitBoundaryVerticesFt != null && explicitBoundaryVerticesFt.Count >= 3)
            {
                for (int i = 0; i < explicitBoundaryVerticesFt.Count; i++)
                {
                    var a = explicitBoundaryVerticesFt[i];
                    var c = explicitBoundaryVerticesFt[(i + 1) % explicitBoundaryVerticesFt.Count];
                    spec.BoundaryEdgesFt.Add((a, c));
                }

                if (explicitSlopeArrowFt.HasValue)
                {
                    tail = explicitSlopeArrowFt.Value.Tail;
                    head = explicitSlopeArrowFt.Value.Head;
                }
                else if (curveStartFt.HasValue && curveEndFt.HasValue)
                {
                    tail = (curveStartFt.Value.X, curveStartFt.Value.Y);
                    head = (curveEndFt.Value.X, curveEndFt.Value.Y);
                    curveDeltaZ = curveEndFt.Value.Z - curveStartFt.Value.Z;
                }
                else
                {
                    // Derive slope arrow from the longest boundary edge direction, anchored at a boundary midpoint
                    int bestIdx = 0;
                    double bestLen = -1.0;
                    for (int i = 0; i < spec.BoundaryEdgesFt.Count; i++)
                    {
                        var e = spec.BoundaryEdgesFt[i];
                        double len = Math.Sqrt(Math.Pow(e.End.X - e.Start.X, 2) + Math.Pow(e.End.Y - e.Start.Y, 2));
                        if (len > bestLen)
                        {
                            bestLen = len;
                            bestIdx = i;
                        }
                    }
                    var longest = spec.BoundaryEdgesFt[bestIdx];
                    tail = longest.Start;
                    head = longest.End;
                }
            }
            else if (curveStartFt.HasValue && curveEndFt.HasValue)
            {
                double sx = curveStartFt.Value.X;
                double sy = curveStartFt.Value.Y;
                double ex = curveEndFt.Value.X;
                double ey = curveEndFt.Value.Y;
                curveDeltaZ = curveEndFt.Value.Z - curveStartFt.Value.Z;

                double vx = ex - sx;
                double vy = ey - sy;
                double len = Math.Sqrt(vx * vx + vy * vy);
                if (len < 1e-6)
                    throw new ArgumentException("Ramp centerline curve has zero horizontal length.");

                double dx = vx / len;
                double dy = vy / len;
                // Right-hand perpendicular in XY: (dy, -dx)
                double rx = dy;
                double ry = -dx;
                double halfW = (widthFt > 1e-4 ? widthFt : (1500.0 / 304.8)) * 0.5;

                // CCW rectangle: p0 (start-right) -> p1 (end-right) -> p2 (end-left) -> p3 (start-left)
                var p0 = (sx + rx * halfW, sy + ry * halfW);
                var p1 = (ex + rx * halfW, ey + ry * halfW);
                var p2 = (ex - rx * halfW, ey - ry * halfW);
                var p3 = (sx - rx * halfW, sy - ry * halfW);

                spec.BoundaryEdgesFt.Add((p0, p1));
                spec.BoundaryEdgesFt.Add((p1, p2));
                spec.BoundaryEdgesFt.Add((p2, p3));
                spec.BoundaryEdgesFt.Add((p3, p0));

                if (explicitSlopeArrowFt.HasValue)
                {
                    tail = explicitSlopeArrowFt.Value.Tail;
                    head = explicitSlopeArrowFt.Value.Head;
                }
                else
                {
                    // Tail lies exactly on boundary edge p3->p0 (midpoint = curve start); head on p1->p2 (curve end).
                    tail = (sx, sy);
                    head = (ex, ey);
                }
            }
            else
            {
                throw new ArgumentException("Ramp requires either 'curve' or 'boundary' (or 'runs').");
            }

            double runLen = Math.Sqrt(Math.Pow(head.X - tail.X, 2) + Math.Pow(head.Y - tail.Y, 2));
            if (runLen < 1e-6)
                throw new ArgumentException("Ramp slope arrow has zero horizontal length.");

            double riseFt;
            double slopeTan;
            if (explicitHeightFt.HasValue)
            {
                riseFt = explicitHeightFt.Value;
                slopeTan = riseFt / runLen;
            }
            else if (topLevelElevFt.HasValue)
            {
                riseFt = topLevelElevFt.Value - (baseLevelElevFt + baseOffsetFt);
                slopeTan = riseFt / runLen;
            }
            else if (explicitSlopeTan.HasValue)
            {
                slopeTan = explicitSlopeTan.Value;
                riseFt = slopeTan * runLen;
            }
            else if (curveDeltaZ.HasValue && Math.Abs(curveDeltaZ.Value) > 1e-5)
            {
                riseFt = curveDeltaZ.Value;
                slopeTan = riseFt / runLen;
            }
            else
            {
                slopeTan = 1.0 / 12.0;
                riseFt = slopeTan * runLen;
            }

            spec.SlopeArrowTailFt = tail;
            spec.SlopeArrowHeadFt = head;
            spec.RunLengthFt = runLen;
            spec.RiseFt = riseFt;
            spec.SlopeTan = slopeTan;
            spec.SlopeAngleRad = Math.Atan2(riseFt, runLen);
            return spec;
        }

        internal sealed class PulledRampGeometry
        {
            public (double X, double Y, double Z) StartFt { get; set; }
            public (double X, double Y, double Z) EndFt { get; set; }
            public double RunLengthFt { get; set; }
            public double WidthFt { get; set; }
            public double HeightFt { get; set; }
            public double SlopeTan { get; set; }
            public double EffectiveBaseOffsetFt { get; set; }
            public bool IsRectangle { get; set; }
        }

        /// <summary>
        /// Resolves a Revit floor slope arrow's tail elevation (feet) and signed tangent slope
        /// (<c>rise / run</c> along Tail -> Head) from <c>SPECIFY_SLOPE_OR_OFFSET</c>, <c>ROOF_SLOPE</c>,
        /// and head/tail elevation offsets.
        /// </summary>
        internal static (double TailZFt, double SlopeTan) ResolveSlopeArrowSlopeAndTailZ(
            int? specifySlopeOrOffset,
            double? arrowRoofSlope,
            double? floorRoofSlope,
            double tailBaseZFt,
            double headBaseZFt,
            double tailHeightOffsetFt,
            double headHeightOffsetFt,
            double arrowLenXyFt)
        {
            double tailZFt = tailBaseZFt + tailHeightOffsetFt;
            double headZFt = headBaseZFt + headHeightOffsetFt;

            // SPECIFY_SLOPE_OR_OFFSET == 0 -> "Height at Tail" (head/tail offsets drive the slope)
            if (specifySlopeOrOffset == 0)
            {
                double offsetSlope = arrowLenXyFt > 1e-6 ? (headZFt - tailZFt) / arrowLenXyFt : 0.0;
                if (Math.Abs(offsetSlope) > 1e-9)
                    return (tailZFt, offsetSlope);
            }

            // SPECIFY_SLOPE_OR_OFFSET == 1 -> "Slope" (ROOF_SLOPE drives the slope)
            if (arrowRoofSlope.HasValue && Math.Abs(arrowRoofSlope.Value) > 1e-9)
                return (tailZFt, arrowRoofSlope.Value);

            if (arrowLenXyFt > 1e-6)
            {
                double offsetSlope = (headZFt - tailZFt) / arrowLenXyFt;
                if (Math.Abs(offsetSlope) > 1e-9)
                    return (tailZFt, offsetSlope);
            }

            if (floorRoofSlope.HasValue && Math.Abs(floorRoofSlope.Value) > 1e-9)
                return (tailZFt, floorRoofSlope.Value);

            return (tailZFt, 0.0);
        }

        /// <summary>
        /// Pure-managed extraction of ramp <c>start</c>, <c>end</c>, <c>width</c>, <c>height</c>,
        /// <c>slope</c>, effective <c>base_offset</c>, and rectangle classification from a sloped
        /// floor's boundary polygon and slope arrow.
        /// Always orients <c>StartFt -> EndFt</c> uphill (<c>SlopeTan &gt; 0</c>, <c>HeightFt &gt; 0</c>).
        /// </summary>
        internal static PulledRampGeometry ExtractPulledRampGeometry(
            IReadOnlyList<(double X, double Y)> boundaryVerticesFt,
            bool allEdgesStraight,
            (double X, double Y) arrowTailFt,
            (double X, double Y) arrowHeadFt,
            double tailZFt,
            double signedSlopeTan,
            double levelElevFt)
        {
            if (boundaryVerticesFt == null || boundaryVerticesFt.Count < 3)
                return null;

            double vx = arrowHeadFt.X - arrowTailFt.X;
            double vy = arrowHeadFt.Y - arrowTailFt.Y;
            double arrowLen = Math.Sqrt(vx * vx + vy * vy);
            if (arrowLen < 1e-6 || Math.Abs(signedSlopeTan) < 1e-9)
                return null;

            double ux = vx / arrowLen;
            double uy = vy / arrowLen;
            double dx = signedSlopeTan >= 0.0 ? ux : -ux;
            double dy = signedSlopeTan >= 0.0 ? uy : -uy;
            double absSlope = Math.Abs(signedSlopeTan);

            // Right-hand perpendicular in XY: (dy, -dx)
            double rx = dy;
            double ry = -dx;

            double sMin = double.PositiveInfinity, sMax = double.NegativeInfinity;
            double tMin = double.PositiveInfinity, tMax = double.NegativeInfinity;
            var projected = new List<(double S, double T)>(boundaryVerticesFt.Count);
            foreach (var v in boundaryVerticesFt)
            {
                double px = v.X - arrowTailFt.X;
                double py = v.Y - arrowTailFt.Y;
                double s = px * dx + py * dy;
                double t = px * rx + py * ry;
                projected.Add((s, t));
                if (s < sMin) sMin = s;
                if (s > sMax) sMax = s;
                if (t < tMin) tMin = t;
                if (t > tMax) tMax = t;
            }

            double runLen = sMax - sMin;
            double width = tMax - tMin;
            if (runLen < 1e-5 || width < 1e-5)
                return null;

            double tMid = (tMin + tMax) * 0.5;
            double startX = arrowTailFt.X + sMin * dx + tMid * rx;
            double startY = arrowTailFt.Y + sMin * dy + tMid * ry;
            double endX = arrowTailFt.X + sMax * dx + tMid * rx;
            double endY = arrowTailFt.Y + sMax * dy + tMid * ry;

            // Top surface elevation at any point p is tailZFt + absSlope * ((p - tail) . d).
            double zStart = tailZFt + absSlope * sMin;
            double zEnd = tailZFt + absSlope * sMax;
            double height = zEnd - zStart;

            bool isRect = allEdgesStraight && IsAlignedRampRectangle(projected, sMin, sMax, tMin, tMax);

            return new PulledRampGeometry
            {
                StartFt = (startX, startY, zStart),
                EndFt = (endX, endY, zEnd),
                RunLengthFt = runLen,
                WidthFt = width,
                HeightFt = height,
                SlopeTan = absSlope,
                EffectiveBaseOffsetFt = zStart - levelElevFt,
                IsRectangle = isRect
            };
        }

        private static bool IsAlignedRampRectangle(
            List<(double S, double T)> projected,
            double sMin,
            double sMax,
            double tMin,
            double tMax)
        {
            const double dupTol = 1e-5;
            const double colTol = 0.5 / 304.8; // 0.5 mm
            const double cornerTol = 1.0 / 304.8; // 1.0 mm

            // 1. Remove consecutive duplicates (including closing duplicate)
            var clean = new List<(double S, double T)>(projected.Count);
            foreach (var p in projected)
            {
                if (clean.Count == 0 ||
                    Math.Sqrt(Math.Pow(p.S - clean[clean.Count - 1].S, 2) + Math.Pow(p.T - clean[clean.Count - 1].T, 2)) > dupTol)
                {
                    clean.Add(p);
                }
            }
            while (clean.Count > 1 &&
                   Math.Sqrt(Math.Pow(clean[0].S - clean[clean.Count - 1].S, 2) + Math.Pow(clean[0].T - clean[clean.Count - 1].T, 2)) <= dupTol)
            {
                clean.RemoveAt(clean.Count - 1);
            }
            if (clean.Count < 4)
                return false;

            // 2. Simplify collinear consecutive vertices
            var corners = new List<(double S, double T)>(clean.Count);
            int n = clean.Count;
            for (int i = 0; i < n; i++)
            {
                var prev = clean[(i - 1 + n) % n];
                var curr = clean[i];
                var next = clean[(i + 1) % n];
                double chordS = next.S - prev.S;
                double chordT = next.T - prev.T;
                double chordLen = Math.Sqrt(chordS * chordS + chordT * chordT);
                if (chordLen > dupTol)
                {
                    double perpDist = Math.Abs((curr.S - prev.S) * chordT - (curr.T - prev.T) * chordS) / chordLen;
                    double dot = (curr.S - prev.S) * chordS + (curr.T - prev.T) * chordT;
                    if (perpDist <= colTol && dot >= -colTol * chordLen && dot <= chordLen * chordLen + colTol * chordLen)
                        continue;
                }
                corners.Add(curr);
            }

            if (corners.Count != 4)
                return false;

            // 3. Every corner must land on one of the 4 distinct (sMin/sMax, tMin/tMax) corners
            int mask = 0;
            foreach (var c in corners)
            {
                bool atSMin = Math.Abs(c.S - sMin) <= cornerTol;
                bool atSMax = Math.Abs(c.S - sMax) <= cornerTol;
                bool atTMin = Math.Abs(c.T - tMin) <= cornerTol;
                bool atTMax = Math.Abs(c.T - tMax) <= cornerTol;
                if ((!atSMin && !atSMax) || (!atTMin && !atTMax))
                    return false;
                int bit = (atSMax ? 1 : 0) | (atTMax ? 2 : 0);
                mask |= (1 << bit);
            }
            return mask == 0b1111;
        }

        /// <summary>
        /// Checks whether a DirectShape ramp's current bounding box still matches the size recorded when
        /// bimmux built it (rejecting rotations or geometry replacements) and outputs any pure translation delta.
        /// </summary>
        internal static bool TryComputeRampSpecTranslationDelta(
            (double X, double Y, double Z) storedMinFt,
            (double X, double Y, double Z) storedMaxFt,
            (double X, double Y, double Z) currentMinFt,
            (double X, double Y, double Z) currentMaxFt,
            out (double X, double Y, double Z) deltaFt)
        {
            const double sizeTolFt = 3.0 / 304.8; // 3 mm tolerance for triangulation/bbox rounding
            double sx0 = storedMaxFt.X - storedMinFt.X;
            double sy0 = storedMaxFt.Y - storedMinFt.Y;
            double sz0 = storedMaxFt.Z - storedMinFt.Z;
            double sx1 = currentMaxFt.X - currentMinFt.X;
            double sy1 = currentMaxFt.Y - currentMinFt.Y;
            double sz1 = currentMaxFt.Z - currentMinFt.Z;

            if (Math.Abs(sx1 - sx0) > sizeTolFt || Math.Abs(sy1 - sy0) > sizeTolFt || Math.Abs(sz1 - sz0) > sizeTolFt)
            {
                deltaFt = (0.0, 0.0, 0.0);
                return false;
            }

            double cx0 = (storedMinFt.X + storedMaxFt.X) * 0.5;
            double cy0 = (storedMinFt.Y + storedMaxFt.Y) * 0.5;
            double cz0 = (storedMinFt.Z + storedMaxFt.Z) * 0.5;
            double cx1 = (currentMinFt.X + currentMaxFt.X) * 0.5;
            double cy1 = (currentMinFt.Y + currentMaxFt.Y) * 0.5;
            double cz1 = (currentMinFt.Z + currentMaxFt.Z) * 0.5;

            deltaFt = (cx1 - cx0, cy1 - cy0, cz1 - cz0);
            return true;
        }

        private static List<object> PointFtToList(double x, double y, double z) =>
            new List<object> { x, y, z };

        private static bool TryReadStoredPointFt(object obj, out (double X, double Y, double Z) pt)
        {
            if (obj is IList<object> list && list.Count == 3)
            {
                try
                {
                    pt = (Convert.ToDouble(list[0]), Convert.ToDouble(list[1]), Convert.ToDouble(list[2]));
                    return true;
                }
                catch { }
            }
            pt = (0.0, 0.0, 0.0);
            return false;
        }

        private static Dictionary<string, object> SerializeRevitCurveFt(Curve c, double? startZOverride = null, double? endZOverride = null)
        {
            if (c == null) return null;
            var p0 = c.GetEndPoint(0);
            var p1 = c.GetEndPoint(1);
            double z0 = startZOverride ?? p0.Z;
            double z1 = endZOverride ?? p1.Z;

            if (c is Line)
            {
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "line",
                    ["start"] = PointFtToList(p0.X, p0.Y, z0),
                    ["end"] = PointFtToList(p1.X, p1.Y, z1)
                };
            }
            if (c is Arc arc)
            {
                var pm = arc.Evaluate(0.5, true);
                double zm = (startZOverride.HasValue && endZOverride.HasValue) ? (z0 + z1) * 0.5 : pm.Z;
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "arc",
                    ["start"] = PointFtToList(p0.X, p0.Y, z0),
                    ["mid"] = PointFtToList(pm.X, pm.Y, zm),
                    ["end"] = PointFtToList(p1.X, p1.Y, z1)
                };
            }
            var tess = c.Tessellate();
            var pts = new List<object>(tess.Count);
            int last = Math.Max(1, tess.Count - 1);
            for (int i = 0; i < tess.Count; i++)
            {
                double zi = (startZOverride.HasValue && endZOverride.HasValue)
                    ? z0 + (z1 - z0) * ((double)i / last)
                    : tess[i].Z;
                pts.Add(PointFtToList(tess[i].X, tess[i].Y, zi));
            }
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "nurbs",
                ["points"] = pts
            };
        }

        private static Dictionary<string, object> DecodeStoredCurveFt(
            Dictionary<string, object> stored,
            (double X, double Y, double Z) deltaFt,
            Func<(double X, double Y, double Z), List<object>> toDocXyz)
        {
            if (stored == null) return null;
            string cType = (JsonCodec.GetString(stored, "type", "line") ?? "line").Trim().ToLowerInvariant();
            List<object> Xf((double X, double Y, double Z) p) =>
                toDocXyz((p.X + deltaFt.X, p.Y + deltaFt.Y, p.Z + deltaFt.Z));

            if (cType == "arc" &&
                TryReadStoredPointFt(stored.TryGetValue("start", out var asObj) ? asObj : null, out var aStart) &&
                TryReadStoredPointFt(stored.TryGetValue("mid", out var amObj) ? amObj : null, out var aMid) &&
                TryReadStoredPointFt(stored.TryGetValue("end", out var aeObj) ? aeObj : null, out var aEnd))
            {
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "arc",
                    ["start"] = Xf(aStart),
                    ["mid"] = Xf(aMid),
                    ["end"] = Xf(aEnd)
                };
            }

            if (cType == "nurbs" && stored.TryGetValue("points", out var ptsObj) && ptsObj is IList<object> rawPts)
            {
                var outPts = new List<object>(rawPts.Count);
                foreach (var item in rawPts)
                {
                    if (TryReadStoredPointFt(item, out var p))
                        outPts.Add(Xf(p));
                }
                if (outPts.Count >= 2)
                {
                    return new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["type"] = "nurbs",
                        ["points"] = outPts
                    };
                }
            }

            if (TryReadStoredPointFt(stored.TryGetValue("start", out var lsObj) ? lsObj : null, out var lStart) &&
                TryReadStoredPointFt(stored.TryGetValue("end", out var leObj) ? leObj : null, out var lEnd))
            {
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "line",
                    ["start"] = Xf(lStart),
                    ["end"] = Xf(lEnd)
                };
            }

            return null;
        }

        /// <summary>
        /// Pure decoder converting a stored DirectShape ramp specification (Revit internal feet) into Scene IR fields
        /// in document units. Returns false when the stored spec is invalid or empty.
        /// </summary>
        internal static bool DecodeDirectShapeRampSpecToFields(
            Dictionary<string, object> spec,
            (double X, double Y, double Z) deltaFt,
            Func<(double X, double Y, double Z), List<object>> toDocXyz,
            Func<double, double> fromFeet,
            Dictionary<string, object> fields)
        {
            if (spec == null || fields == null || toDocXyz == null || fromFeet == null)
                return false;

            List<object> Xf((double X, double Y, double Z) p) =>
                toDocXyz((p.X + deltaFt.X, p.Y + deltaFt.Y, p.Z + deltaFt.Z));

            object ElevDoc(double zFt) => toDocXyz((0.0, 0.0, zFt + deltaFt.Z))[2];

            bool hasAnyGeometry = false;

            string lvl = JsonCodec.GetString(spec, "level");
            if (!string.IsNullOrEmpty(lvl))
                fields["level"] = lvl;

            string topLvl = JsonCodec.GetString(spec, "top_level");
            if (!string.IsNullOrEmpty(topLvl))
                fields["top_level"] = topLvl;

            string typeName = JsonCodec.GetString(spec, "type_name");
            if (!string.IsNullOrEmpty(typeName))
                fields["type_name"] = typeName;

            string mat = JsonCodec.GetString(spec, "material");
            if (!string.IsNullOrEmpty(mat))
                fields["material"] = mat;

            if (TryGetOptionalDouble(spec, "base_offset_ft") is double boFt)
                fields["base_offset"] = fromFeet(boFt + deltaFt.Z);
            if (TryGetOptionalDouble(spec, "top_offset_ft") is double toFt)
                fields["top_offset"] = fromFeet(toFt);
            if (TryGetOptionalDouble(spec, "width_ft") is double wFt && wFt > 1e-6)
                fields["width"] = fromFeet(wFt);
            if (TryGetOptionalDouble(spec, "thickness_ft") is double tFt && tFt > 1e-6)
                fields["thickness"] = fromFeet(tFt);
            if (TryGetOptionalDouble(spec, "height_ft") is double hFt && hFt > 1e-6)
                fields["height"] = fromFeet(hFt);
            if (TryGetOptionalDouble(spec, "slope") is double slope && slope > 1e-6)
                fields["slope"] = Math.Round(slope, 6);
            if (JsonCodec.GetBool(spec, "solid", false))
                fields["solid"] = true;

            if (spec.TryGetValue("runs", out var runsObj) && runsObj is IList<object> rawRuns && rawRuns.Count > 0)
            {
                var outRuns = new List<object>(rawRuns.Count);
                foreach (var rDict in rawRuns.OfType<Dictionary<string, object>>())
                {
                    var outRun = new Dictionary<string, object>(StringComparer.Ordinal);
                    string rType = JsonCodec.GetString(rDict, "type");
                    if (!string.IsNullOrEmpty(rType))
                        outRun["type"] = rType;
                    if (TryGetOptionalDouble(rDict, "width_ft") is double rwFt && rwFt > 1e-6)
                        outRun["width"] = fromFeet(rwFt);
                    if (TryGetOptionalDouble(rDict, "thickness_ft") is double rtFt && rtFt > 1e-6)
                        outRun["thickness"] = fromFeet(rtFt);
                    if (TryGetOptionalDouble(rDict, "base_elevation_ft") is double rBaseFt)
                        outRun["base_elevation"] = ElevDoc(rBaseFt);
                    if (TryGetOptionalDouble(rDict, "height_ft") is double rhFt && rhFt > 1e-6)
                        outRun["height"] = fromFeet(rhFt);
                    if (TryGetOptionalDouble(rDict, "slope") is double rSlope && rSlope > 1e-6)
                        outRun["slope"] = Math.Round(rSlope, 6);
                    if (rDict.TryGetValue("curve", out var rcObj) && rcObj is Dictionary<string, object> rcDict)
                    {
                        var decodedCurve = DecodeStoredCurveFt(rcDict, deltaFt, toDocXyz);
                        if (decodedCurve != null)
                            outRun["curve"] = decodedCurve;
                    }
                    if (TryReadStoredPointFt(rDict.TryGetValue("start_ft", out var rsObj) ? rsObj : null, out var rStart))
                        outRun["start"] = Xf(rStart);
                    if (TryReadStoredPointFt(rDict.TryGetValue("end_ft", out var reObj) ? reObj : null, out var rEnd))
                        outRun["end"] = Xf(rEnd);

                    if (outRun.ContainsKey("curve") || (outRun.ContainsKey("start") && outRun.ContainsKey("end")))
                        outRuns.Add(outRun);
                }
                if (outRuns.Count > 0)
                {
                    fields["runs"] = outRuns;
                    hasAnyGeometry = true;
                }
            }

            if (spec.TryGetValue("landings", out var landObj) && landObj is IList<object> rawLandings && rawLandings.Count > 0)
            {
                var outLandings = new List<object>(rawLandings.Count);
                foreach (var lDict in rawLandings.OfType<Dictionary<string, object>>())
                {
                    if (!lDict.TryGetValue("boundary", out var lbObj) || !(lbObj is IList<object> rawLb) || rawLb.Count < 3)
                        continue;
                    var outLoop = new List<object>(rawLb.Count);
                    foreach (var cDict in rawLb.OfType<Dictionary<string, object>>())
                    {
                        var decoded = DecodeStoredCurveFt(cDict, deltaFt, toDocXyz);
                        if (decoded != null)
                            outLoop.Add(decoded);
                    }
                    if (outLoop.Count < 3) continue;

                    var outLanding = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["boundary"] = outLoop
                    };
                    if (TryGetOptionalDouble(lDict, "elevation_ft") is double leFt)
                        outLanding["elevation"] = ElevDoc(leFt);
                    if (TryGetOptionalDouble(lDict, "thickness_ft") is double ltFt && ltFt > 1e-6)
                        outLanding["thickness"] = fromFeet(ltFt);
                    outLandings.Add(outLanding);
                }
                if (outLandings.Count > 0)
                    fields["landings"] = outLandings;
            }

            if (spec.TryGetValue("curve", out var topCurveObj) && topCurveObj is Dictionary<string, object> topCurveDict)
            {
                var decoded = DecodeStoredCurveFt(topCurveDict, deltaFt, toDocXyz);
                if (decoded != null)
                {
                    fields["curve"] = decoded;
                    hasAnyGeometry = true;
                }
            }
            if (TryReadStoredPointFt(spec.TryGetValue("start_ft", out var sObj) ? sObj : null, out var startPt))
            {
                fields["start"] = Xf(startPt);
                hasAnyGeometry = true;
            }
            if (TryReadStoredPointFt(spec.TryGetValue("end_ft", out var eObj) ? eObj : null, out var endPt))
                fields["end"] = Xf(endPt);

            if (spec.TryGetValue("boundary", out var bndObj) && bndObj is IList<object> rawBnd && rawBnd.Count >= 3)
            {
                var outBnd = new List<object>(rawBnd.Count);
                foreach (var cDict in rawBnd.OfType<Dictionary<string, object>>())
                {
                    var decoded = DecodeStoredCurveFt(cDict, deltaFt, toDocXyz);
                    if (decoded != null)
                        outBnd.Add(decoded);
                }
                if (outBnd.Count >= 3)
                {
                    fields["boundary"] = outBnd;
                    hasAnyGeometry = true;
                }
            }

            return hasAnyGeometry;
        }

        private static bool TryComputeGeometryBoundsFt(
            DirectShape ds,
            IList<GeometryObject> geoms,
            out (double X, double Y, double Z) minFt,
            out (double X, double Y, double Z) maxFt)
        {
            try
            {
                var bb = ds?.get_BoundingBox(null);
                if (bb != null)
                {
                    minFt = (bb.Min.X, bb.Min.Y, bb.Min.Z);
                    maxFt = (bb.Max.X, bb.Max.Y, bb.Max.Z);
                    return true;
                }
            }
            catch { }

            double x0 = double.PositiveInfinity, y0 = double.PositiveInfinity, z0 = double.PositiveInfinity;
            double x1 = double.NegativeInfinity, y1 = double.NegativeInfinity, z1 = double.NegativeInfinity;
            bool any = false;
            if (geoms != null)
            {
                foreach (var g in geoms)
                {
                    BoundingBoxXYZ gbb = null;
                    try
                    {
                        if (g is Solid s) gbb = s.GetBoundingBox();
                    }
                    catch { }
                    if (gbb == null) continue;
                    var t = gbb.Transform ?? Transform.Identity;
                    var corners = new[]
                    {
                        new XYZ(gbb.Min.X, gbb.Min.Y, gbb.Min.Z),
                        new XYZ(gbb.Max.X, gbb.Min.Y, gbb.Min.Z),
                        new XYZ(gbb.Min.X, gbb.Max.Y, gbb.Min.Z),
                        new XYZ(gbb.Max.X, gbb.Max.Y, gbb.Min.Z),
                        new XYZ(gbb.Min.X, gbb.Min.Y, gbb.Max.Z),
                        new XYZ(gbb.Max.X, gbb.Min.Y, gbb.Max.Z),
                        new XYZ(gbb.Min.X, gbb.Max.Y, gbb.Max.Z),
                        new XYZ(gbb.Max.X, gbb.Max.Y, gbb.Max.Z)
                    };
                    foreach (var c in corners)
                    {
                        var p = t.OfPoint(c);
                        if (p.X < x0) x0 = p.X; if (p.X > x1) x1 = p.X;
                        if (p.Y < y0) y0 = p.Y; if (p.Y > y1) y1 = p.Y;
                        if (p.Z < z0) z0 = p.Z; if (p.Z > z1) z1 = p.Z;
                        any = true;
                    }
                }
            }
            minFt = any ? (x0, y0, z0) : (0.0, 0.0, 0.0);
            maxFt = any ? (x1, y1, z1) : (0.0, 0.0, 0.0);
            return any;
        }

        private static void ApplyRampDefaultIfcExport(
            BimBuildContext b,
            Element elem,
            Dictionary<string, object> el,
            string syncKey)
        {
            if (elem == null) return;
            var spec = ExtractIfcExportSpec(el);
            if (string.IsNullOrWhiteSpace(spec.ElementClass))
                TrySetBuiltInStringParam(b, elem, BuiltInParameter.IFC_EXPORT_ELEMENT_AS, "default ramp ifc", "IfcRamp", syncKey);
            if (string.IsNullOrWhiteSpace(spec.PredefinedType))
                TrySetBuiltInStringParam(b, elem, BuiltInParameter.IFC_EXPORT_PREDEFINEDTYPE, "default ramp ifc predefined_type", "STRAIGHT_RUN_RAMP", syncKey);
        }

        /// <summary>
        /// Vertical cut height (along Z) of a ramp slab whose perpendicular thickness is
        /// <paramref name="thicknessFt"/> over horizontal length <paramref name="horizLenFt"/> and
        /// vertical rise <paramref name="riseFt"/>. Matches <c>build_straight_ramp_run_mesh</c> in
        /// <c>crates/bimmux-geom</c> (<c>thickness / cos(pitch)</c>, clamped for steep pitches).
        /// </summary>
        internal static double ComputeVerticalRampThicknessFt(double thicknessFt, double horizLenFt, double riseFt)
        {
            double thick = Math.Max(0.0, thicknessFt);
            if (thick <= 0.0 || horizLenFt <= 1e-6)
                return thick;
            double slopeLen = Math.Sqrt(horizLenFt * horizLenFt + riseFt * riseFt);
            double cosPitch = slopeLen > 1e-9 ? horizLenFt / slopeLen : 1.0;
            return Math.Min(thick / Math.Max(cosPitch, 0.35), thick * 2.5);
        }

        private static Solid BuildSlopedPrismSolid(
            XYZ startTop,
            XYZ endTop,
            double widthFt,
            double thicknessFt)
        {
            var dx = endTop.X - startTop.X;
            var dy = endTop.Y - startTop.Y;
            double horizLen = Math.Sqrt(dx * dx + dy * dy);
            if (horizLen < 1e-5)
                throw new ArgumentException("Ramp run has zero horizontal length.");

            var dirXy = new XYZ(dx / horizLen, dy / horizLen, 0.0);
            var right = new XYZ(dirXy.Y, -dirXy.X, 0.0);
            double halfW = Math.Max(0.05, widthFt) * 0.5;
            double thick = Math.Max(0.05, ComputeVerticalRampThicknessFt(thicknessFt, horizLen, endTop.Z - startTop.Z));

            var offsetLeft = right.Multiply(-halfW);
            var a = startTop + offsetLeft;
            var bPt = endTop + offsetLeft;
            var c = new XYZ(bPt.X, bPt.Y, bPt.Z - thick);
            var d = new XYZ(a.X, a.Y, a.Z - thick);

            var profile = new CurveLoop();
            profile.Append(Line.CreateBound(a, bPt));
            profile.Append(Line.CreateBound(bPt, c));
            profile.Append(Line.CreateBound(c, d));
            profile.Append(Line.CreateBound(d, a));

            return GeometryCreationUtilities.CreateExtrusionGeometry(
                new List<CurveLoop> { profile },
                right,
                Math.Max(0.05, widthFt));
        }

        private static IList<GeometryObject> BuildCurvedRampSolids(
            Curve centerline,
            double startZFt,
            double endZFt,
            double widthFt,
            double thicknessFt,
            ElementId materialId)
        {
            var pts = centerline.Tessellate();
            if (pts == null || pts.Count < 2)
                throw new ArgumentException("Curved ramp centerline produced fewer than 2 tessellation points.");

            var flatPts = new List<XYZ>(pts.Count);
            double totalLen = 0.0;
            var cumLens = new List<double>(pts.Count) { 0.0 };
            for (int i = 0; i < pts.Count; i++)
            {
                var p = new XYZ(pts[i].X, pts[i].Y, 0.0);
                flatPts.Add(p);
                if (i > 0)
                {
                    totalLen += p.DistanceTo(flatPts[i - 1]);
                    cumLens.Add(totalLen);
                }
            }
            if (totalLen < 1e-5)
                throw new ArgumentException("Curved ramp centerline has zero length.");

            double halfW = Math.Max(0.05, widthFt) * 0.5;
            double thick = Math.Max(0.05, ComputeVerticalRampThicknessFt(thicknessFt, totalLen, endZFt - startZFt));
            var matId = materialId ?? ElementId.InvalidElementId;

            var topL = new List<XYZ>(flatPts.Count);
            var topR = new List<XYZ>(flatPts.Count);
            var botL = new List<XYZ>(flatPts.Count);
            var botR = new List<XYZ>(flatPts.Count);

            for (int i = 0; i < flatPts.Count; i++)
            {
                XYZ tangent;
                if (i == 0) tangent = (flatPts[1] - flatPts[0]).Normalize();
                else if (i == flatPts.Count - 1) tangent = (flatPts[i] - flatPts[i - 1]).Normalize();
                else tangent = (flatPts[i + 1] - flatPts[i - 1]).Normalize();

                var right = new XYZ(tangent.Y, -tangent.X, 0.0);
                double t = cumLens[i] / totalLen;
                double zTop = startZFt + t * (endZFt - startZFt);
                double zBot = zTop - thick;
                var center = flatPts[i];

                topL.Add(new XYZ(center.X - right.X * halfW, center.Y - right.Y * halfW, zTop));
                topR.Add(new XYZ(center.X + right.X * halfW, center.Y + right.Y * halfW, zTop));
                botL.Add(new XYZ(center.X - right.X * halfW, center.Y - right.Y * halfW, zBot));
                botR.Add(new XYZ(center.X + right.X * halfW, center.Y + right.Y * halfW, zBot));
            }

            var builder = new TessellatedShapeBuilder();
            builder.OpenConnectedFaceSet(true);

            void AddQuad(XYZ p0, XYZ p1, XYZ p2, XYZ p3)
            {
                builder.AddFace(new TessellatedFace(new List<XYZ> { p0, p1, p2 }, matId));
                builder.AddFace(new TessellatedFace(new List<XYZ> { p0, p2, p3 }, matId));
            }

            int last = flatPts.Count - 1;
            for (int i = 0; i < last; i++)
            {
                // Top face
                AddQuad(topL[i], topR[i], topR[i + 1], topL[i + 1]);
                // Bottom face
                AddQuad(botR[i], botL[i], botL[i + 1], botR[i + 1]);
                // Left side
                AddQuad(botL[i], topL[i], topL[i + 1], botL[i + 1]);
                // Right side
                AddQuad(topR[i], botR[i], botR[i + 1], topR[i + 1]);
            }
            // Start cap and End cap
            AddQuad(botL[0], botR[0], topR[0], topL[0]);
            AddQuad(botR[last], botL[last], topL[last], topR[last]);

            builder.CloseConnectedFaceSet();
            builder.Target = TessellatedShapeBuilderTarget.Solid;
            builder.Fallback = TessellatedShapeBuilderFallback.Mesh;
            builder.Build();
            return builder.GetBuildResult().GetGeometricalObjects();
        }

        private static BimApplyItemResult UpsertRampDirectShape(
            BimBuildContext b,
            Dictionary<string, object> el,
            TrackRecord existing,
            Level baseLevel,
            double? topElevFt,
            double baseOffsetFt,
            double defaultWidthFt,
            double thicknessFt,
            double? explicitHeightFt,
            double? explicitSlopeTan,
            string syncKey)
        {
            double baseZFt = baseLevel.ProjectElevation + baseOffsetFt;
            double totalHeightFt = explicitHeightFt
                ?? (topElevFt.HasValue ? (topElevFt.Value - baseZFt) : 0.0);

            var geoms = new List<GeometryObject>();
            var matId = ResolveMaterialId(b, JsonCodec.GetString(el, "material"), syncKey);
            var storedRuns = new List<object>();
            var storedLandings = new List<object>();
            Dictionary<string, object> storedTopCurve = null;
            List<object> storedTopStart = null;
            List<object> storedTopEnd = null;
            List<object> storedTopBoundary = null;
            double minBuiltZ = double.PositiveInfinity;
            double maxBuiltZ = double.NegativeInfinity;
            bool usedWidth = TryGetOptionalDouble(el, "width").HasValue;

            if (el.TryGetValue("runs", out var runsObj) && runsObj is IList<object> runsList && runsList.Count > 0)
            {
                double curZ = baseZFt;
                int remainingRuns = runsList.Count;
                foreach (var rDict in runsList.OfType<Dictionary<string, object>>())
                {
                    double rWidth = TryGetOptionalDouble(rDict, "width") is double rw && rw > 1e-4
                        ? b.Ctx.ToFeet(rw)
                        : defaultWidthFt;
                    double? explicitRunThickFt = TryGetOptionalDouble(rDict, "thickness") is double rt && rt > 1e-4
                        ? (double?)b.Ctx.ToFeet(rt)
                        : null;
                    double rThick = explicitRunThickFt ?? thicknessFt;
                    double? rBaseElev = TryGetOptionalDouble(rDict, "base_elevation");
                    double runStartZ = rBaseElev.HasValue
                        ? baseZFt + RelativeStairElevationFt(
                            b, rBaseElev.Value, rDict,
                            rDict.ContainsKey("curve") ? "curve" : "start",
                            baseZFt, totalHeightFt)
                        : curZ;
                    double? rHeight = TryGetOptionalDouble(rDict, "height") is double rh ? (double?)b.Ctx.ToFeet(rh) : null;
                    double? rSlope = TryGetOptionalDouble(rDict, "slope");

                    if (rDict.TryGetValue("curve", out var rcObj) && rcObj is Dictionary<string, object> rcDict)
                    {
                        var c = GeometryConverter.ToRevitCurve(rcDict, b.Ctx, b.ShortCurveTol);
                        double runLen = c.Length;
                        double rise = rHeight
                            ?? (rSlope.HasValue ? rSlope.Value * runLen : (totalHeightFt > 1e-4 ? (baseZFt + totalHeightFt - runStartZ) / Math.Max(1, remainingRuns) : runLen * (explicitSlopeTan ?? (1.0 / 12.0))));
                        double runEndZ = runStartZ + rise;

                        if (c is Line ln)
                        {
                            var sTop = new XYZ(ln.GetEndPoint(0).X, ln.GetEndPoint(0).Y, runStartZ);
                            var eTop = new XYZ(ln.GetEndPoint(1).X, ln.GetEndPoint(1).Y, runEndZ);
                            geoms.Add(BuildSlopedPrismSolid(sTop, eTop, rWidth, rThick));
                        }
                        else
                        {
                            foreach (var g in BuildCurvedRampSolids(c, runStartZ, runEndZ, rWidth, rThick, matId))
                                geoms.Add(g);
                        }

                        var sr = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["type"] = JsonCodec.GetString(rDict, "type") ?? (c is Line ? "straight" : "arc"),
                            ["width_ft"] = rWidth,
                            ["base_elevation_ft"] = runStartZ,
                            ["curve"] = SerializeRevitCurveFt(c, runStartZ, runEndZ),
                            ["start_ft"] = PointFtToList(c.GetEndPoint(0).X, c.GetEndPoint(0).Y, runStartZ),
                            ["end_ft"] = PointFtToList(c.GetEndPoint(1).X, c.GetEndPoint(1).Y, runEndZ)
                        };
                        if (explicitRunThickFt.HasValue) sr["thickness_ft"] = explicitRunThickFt.Value;
                        if (Math.Abs(rise) > 1e-6) sr["height_ft"] = rise;
                        if (rSlope.HasValue && rSlope.Value > 1e-6) sr["slope"] = rSlope.Value;
                        storedRuns.Add(sr);
                        usedWidth = true;
                        minBuiltZ = Math.Min(minBuiltZ, Math.Min(runStartZ, runEndZ));
                        maxBuiltZ = Math.Max(maxBuiltZ, Math.Max(runStartZ, runEndZ));
                        curZ = runEndZ;
                    }
                    else if (TryReadPointFt(b.Ctx, rDict.TryGetValue("start", out var sObj) ? sObj : null, runStartZ, out var sPt) &&
                             TryReadPointFt(b.Ctx, rDict.TryGetValue("end", out var eObj) ? eObj : null, runStartZ, out var ePt))
                    {
                        double runLen = Math.Sqrt(Math.Pow(ePt.X - sPt.X, 2) + Math.Pow(ePt.Y - sPt.Y, 2));
                        double rise = rHeight
                            ?? (rSlope.HasValue ? rSlope.Value * runLen : (Math.Abs(ePt.Z - sPt.Z) > 1e-4 ? (ePt.Z - sPt.Z) : (totalHeightFt > 1e-4 ? (baseZFt + totalHeightFt - runStartZ) / Math.Max(1, remainingRuns) : runLen * (explicitSlopeTan ?? (1.0 / 12.0)))));
                        double runEndZ = runStartZ + rise;
                        geoms.Add(BuildSlopedPrismSolid(
                            new XYZ(sPt.X, sPt.Y, runStartZ),
                            new XYZ(ePt.X, ePt.Y, runEndZ),
                            rWidth,
                            rThick));

                        var sr = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["type"] = JsonCodec.GetString(rDict, "type") ?? "straight",
                            ["width_ft"] = rWidth,
                            ["base_elevation_ft"] = runStartZ,
                            ["start_ft"] = PointFtToList(sPt.X, sPt.Y, runStartZ),
                            ["end_ft"] = PointFtToList(ePt.X, ePt.Y, runEndZ)
                        };
                        if (explicitRunThickFt.HasValue) sr["thickness_ft"] = explicitRunThickFt.Value;
                        if (Math.Abs(rise) > 1e-6) sr["height_ft"] = rise;
                        if (rSlope.HasValue && rSlope.Value > 1e-6) sr["slope"] = rSlope.Value;
                        storedRuns.Add(sr);
                        usedWidth = true;
                        minBuiltZ = Math.Min(minBuiltZ, Math.Min(runStartZ, runEndZ));
                        maxBuiltZ = Math.Max(maxBuiltZ, Math.Max(runStartZ, runEndZ));
                        curZ = runEndZ;
                    }
                    remainingRuns--;
                }
            }
            else if (el.TryGetValue("curve", out var curveObj) && curveObj is Dictionary<string, object> curveDict)
            {
                var c = GeometryConverter.ToRevitCurve(curveDict, b.Ctx, b.ShortCurveTol);
                double runLen = c.Length;
                double rise = explicitHeightFt
                    ?? (topElevFt.HasValue ? (topElevFt.Value - baseZFt) : (explicitSlopeTan.HasValue ? explicitSlopeTan.Value * runLen : (Math.Abs(c.GetEndPoint(1).Z - c.GetEndPoint(0).Z) > 1e-4 ? (c.GetEndPoint(1).Z - c.GetEndPoint(0).Z) : runLen / 12.0)));
                double endZ = baseZFt + rise;

                if (c is Line ln)
                {
                    geoms.Add(BuildSlopedPrismSolid(
                        new XYZ(ln.GetEndPoint(0).X, ln.GetEndPoint(0).Y, baseZFt),
                        new XYZ(ln.GetEndPoint(1).X, ln.GetEndPoint(1).Y, endZ),
                        defaultWidthFt,
                        thicknessFt));
                }
                else
                {
                    foreach (var g in BuildCurvedRampSolids(c, baseZFt, endZ, defaultWidthFt, thicknessFt, matId))
                        geoms.Add(g);
                }

                storedTopCurve = SerializeRevitCurveFt(c, baseZFt, endZ);
                storedTopStart = PointFtToList(c.GetEndPoint(0).X, c.GetEndPoint(0).Y, baseZFt);
                storedTopEnd = PointFtToList(c.GetEndPoint(1).X, c.GetEndPoint(1).Y, endZ);
                usedWidth = true;
                minBuiltZ = Math.Min(minBuiltZ, Math.Min(baseZFt, endZ));
                maxBuiltZ = Math.Max(maxBuiltZ, Math.Max(baseZFt, endZ));
            }
            else if (el.TryGetValue("boundary", out var bndObj) && bndObj is IList<object> rawBnd && rawBnd.Count >= 3)
            {
                var loop = BuildOpenOrClosedHorizontalCurveLoop(rawBnd, b.Ctx, baseZFt - thicknessFt, b.ShortCurveTol, requireClosed: true);
                var solid = GeometryCreationUtilities.CreateExtrusionGeometry(new List<CurveLoop> { loop }, XYZ.BasisZ, Math.Max(0.05, thicknessFt));
                if (solid != null && solid.Volume > 1e-9)
                    geoms.Add(solid);
                storedTopBoundary = new List<object>();
                foreach (Curve bc in loop)
                    storedTopBoundary.Add(SerializeRevitCurveFt(bc, baseZFt, baseZFt));
            }

            if (el.TryGetValue("landings", out var landObj) && landObj is IList<object> landingsList)
            {
                foreach (var lDict in landingsList.OfType<Dictionary<string, object>>())
                {
                    if (!lDict.TryGetValue("boundary", out var lBndObj) || !(lBndObj is IList<object> rawLBnd) || rawLBnd.Count < 3)
                        continue;
                    double lElev = TryGetOptionalDouble(lDict, "elevation") is double le
                        ? baseZFt + RelativeStairElevationFt(b, le, lDict, "boundary", baseZFt, totalHeightFt)
                        : baseZFt + (totalHeightFt > 1e-4 ? totalHeightFt * 0.5 : 0.0);
                    double lThick = TryGetOptionalDouble(lDict, "thickness") is double lt && lt > 1e-4
                        ? b.Ctx.ToFeet(lt)
                        : thicknessFt;
                    var loop = BuildOpenOrClosedHorizontalCurveLoop(rawLBnd, b.Ctx, lElev - lThick, b.ShortCurveTol, requireClosed: true);
                    var solid = GeometryCreationUtilities.CreateExtrusionGeometry(new List<CurveLoop> { loop }, XYZ.BasisZ, Math.Max(0.05, lThick));
                    if (solid != null && solid.Volume > 1e-9)
                        geoms.Add(solid);

                    var lCurves = new List<object>();
                    foreach (Curve lc in loop)
                        lCurves.Add(SerializeRevitCurveFt(lc, lElev, lElev));
                    storedLandings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["elevation_ft"] = lElev,
                        ["thickness_ft"] = lThick,
                        ["boundary"] = lCurves
                    });
                }
            }

            if (geoms.Count == 0)
                throw new ArgumentException($"Ramp '{syncKey}' produced no geometry. Supply 'curve', 'boundary', or 'runs'.");

            var catId = new ElementId(BuiltInCategory.OST_Ramps);
            if (!DirectShape.IsValidCategoryId(catId, b.Doc))
                catId = new ElementId(BuiltInCategory.OST_GenericModel);

            DirectShape ds;
            string action;
            if (existing?.Element is DirectShape existingDs && existingDs.Category?.Id == catId)
            {
                existingDs.SetShape(geoms);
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
                ds.SetShape(geoms);
                action = recreated ? "recreated" : "created";
            }

            ApplyRampDefaultIfcExport(b, ds, el, syncKey);

            // Persist DirectShape ramp geometry metadata in its own ExtensibleStorage schema so pull returns
            // runs, landings, width, thickness and height without breaking old models.
            var rampSpec = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["v"] = 1,
                ["level"] = baseLevel.Name ?? string.Empty,
                ["base_offset_ft"] = baseOffsetFt,
                ["thickness_ft"] = thicknessFt
            };
            string topLvlName = JsonCodec.GetString(el, "top_level");
            if (!string.IsNullOrWhiteSpace(topLvlName))
            {
                rampSpec["top_level"] = topLvlName;
                if (TryGetOptionalDouble(el, "top_offset") is double rawTo)
                    rampSpec["top_offset_ft"] = b.Ctx.ToFeet(rawTo);
            }
            string reqTypeName = JsonCodec.GetString(el, "type_name");
            if (!string.IsNullOrWhiteSpace(reqTypeName))
                rampSpec["type_name"] = reqTypeName;
            string reqMatName = JsonCodec.GetString(el, "material");
            if (!string.IsNullOrWhiteSpace(reqMatName))
                rampSpec["material"] = reqMatName;
            if (usedWidth && defaultWidthFt > 1e-6)
                rampSpec["width_ft"] = defaultWidthFt;
            double effectiveHeightFt = totalHeightFt > 1e-6
                ? totalHeightFt
                : (maxBuiltZ > minBuiltZ + 1e-6 ? maxBuiltZ - minBuiltZ : 0.0);
            if (effectiveHeightFt > 1e-6)
                rampSpec["height_ft"] = effectiveHeightFt;
            if (explicitSlopeTan.HasValue && explicitSlopeTan.Value > 1e-6)
                rampSpec["slope"] = explicitSlopeTan.Value;
            if (JsonCodec.GetBool(el, "solid", false))
                rampSpec["solid"] = true;
            if (storedRuns.Count > 0)
                rampSpec["runs"] = storedRuns;
            if (storedLandings.Count > 0)
                rampSpec["landings"] = storedLandings;
            if (storedTopCurve != null)
                rampSpec["curve"] = storedTopCurve;
            if (storedTopStart != null)
                rampSpec["start_ft"] = storedTopStart;
            if (storedTopEnd != null)
                rampSpec["end_ft"] = storedTopEnd;
            if (storedTopBoundary != null && storedTopBoundary.Count >= 3)
                rampSpec["boundary"] = storedTopBoundary;
            if (TryComputeGeometryBoundsFt(ds, geoms, out var bMinFt, out var bMaxFt))
            {
                rampSpec["bbox_min_ft"] = PointFtToList(bMinFt.X, bMinFt.Y, bMinFt.Z);
                rampSpec["bbox_max_ft"] = PointFtToList(bMaxFt.X, bMaxFt.Y, bMaxFt.Z);
            }
            ElementTracker.WriteRampSpec(ds, JsonCodec.Serialize(rampSpec));

            return new BimApplyItemResult { Element = ds, Action = action };
        }

        private static BimApplyItemResult UpsertRamp(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var topLevelName = JsonCodec.GetString(el, "top_level");
            Level topLevel = !string.IsNullOrWhiteSpace(topLevelName) ? ResolveLevel(b, topLevelName, syncKey) : null;

            double? topElevFt = topLevel?.ProjectElevation + b.Ctx.ToFeet(GetDouble(el, "top_offset", 0.0));
            double baseOffsetFt = b.Ctx.ToFeet(GetDouble(el, "base_offset", 0.0));
            double defaultWidthFt = b.Ctx.ToFeet(GetDouble(el, "width", b.Ctx.Units == "m" ? 1.5 : 1500.0));
            double? rawThickness = TryGetOptionalDouble(el, "thickness");
            bool thicknessIsKnown = rawThickness.HasValue && rawThickness.Value > 1e-6;
            double thicknessFt = thicknessIsKnown
                ? b.Ctx.ToFeet(rawThickness.Value)
                : b.Ctx.ToFeet(b.Ctx.Units == "m" ? 0.2 : 200.0);
            double? explicitHeightFt = TryGetOptionalDouble(el, "height") is double hv ? (double?)b.Ctx.ToFeet(hv) : null;
            double? explicitSlopeTan = TryGetOptionalDouble(el, "slope");

            string rep = SelectRampRepresentation(el);
            if (rep == "direct_shape")
            {
                return UpsertRampDirectShape(
                    b, el, existing, level, topElevFt, baseOffsetFt, defaultWidthFt, thicknessFt,
                    explicitHeightFt, explicitSlopeTan, syncKey);
            }

            // Single-flight straight sloped_floor representation using Revit Floor.Create(..., slopeArrow, slopeTan)
            // Extract optional single run fallback if 'curve' and 'boundary' are omitted but 'runs' has 1 item
            Dictionary<string, object> geomSource = el;
            if (!el.ContainsKey("curve") && !el.ContainsKey("boundary") &&
                el.TryGetValue("runs", out var singleRunsObj) && singleRunsObj is IList<object> singleRuns && singleRuns.Count == 1 &&
                singleRuns[0] is Dictionary<string, object> firstRun)
            {
                geomSource = firstRun;
                if (TryGetOptionalDouble(firstRun, "width") is double rw && rw > 1e-4)
                    defaultWidthFt = b.Ctx.ToFeet(rw);
                if (!thicknessIsKnown && TryGetOptionalDouble(firstRun, "thickness") is double rth && rth > 1e-6)
                {
                    thicknessFt = b.Ctx.ToFeet(rth);
                    thicknessIsKnown = true;
                }
                if (!explicitHeightFt.HasValue && TryGetOptionalDouble(firstRun, "height") is double rh)
                    explicitHeightFt = b.Ctx.ToFeet(rh);
                if (!explicitSlopeTan.HasValue && TryGetOptionalDouble(firstRun, "slope") is double rs)
                    explicitSlopeTan = rs;
            }

            // FloorType CompoundStructure thickness is measured perpendicular to the sloped surface,
            // matching build_ramp_mesh in bimmux-geom (vertical cut = thickness / cos(pitch)).
            var floorType = ResolveRampFloorType(b, el, JsonCodec.GetString(el, "type_name"), thicknessFt, thicknessIsKnown, syncKey);

            (double X, double Y, double Z)? curveStartFt = null;
            (double X, double Y, double Z)? curveEndFt = null;
            if (geomSource.TryGetValue("curve", out var cObj) && cObj is Dictionary<string, object> cDict)
            {
                var c = GeometryConverter.ToRevitCurve(cDict, b.Ctx, b.ShortCurveTol);
                var p0 = c.GetEndPoint(0);
                var p1 = c.GetEndPoint(1);
                curveStartFt = (p0.X, p0.Y, p0.Z);
                curveEndFt = (p1.X, p1.Y, p1.Z);
            }
            else if (TryReadPointFt(b.Ctx, geomSource.TryGetValue("start", out var rsObj) ? rsObj : null, level.ProjectElevation, out var sPt) &&
                     TryReadPointFt(b.Ctx, geomSource.TryGetValue("end", out var reObj) ? reObj : null, level.ProjectElevation, out var ePt))
            {
                curveStartFt = (sPt.X, sPt.Y, sPt.Z);
                curveEndFt = (ePt.X, ePt.Y, ePt.Z);
            }

            ((double X, double Y) Tail, (double X, double Y) Head)? explicitArrow = null;
            if (el.TryGetValue("slope_arrow", out var saObj) && saObj is Dictionary<string, object> saDict)
            {
                if (TryReadPointFt(b.Ctx, saDict.TryGetValue("start", out var sat) ? sat : null, level.ProjectElevation, out var tPt) &&
                    TryReadPointFt(b.Ctx, saDict.TryGetValue("end", out var sah) ? sah : null, level.ProjectElevation, out var hPt))
                {
                    explicitArrow = ((tPt.X, tPt.Y), (hPt.X, hPt.Y));
                }
            }

            CurveLoop profileLoop;
            List<(double X, double Y)> explicitVerts = null;
            if (geomSource.TryGetValue("boundary", out var bndObj) && bndObj is IList<object> rawBoundary && rawBoundary.Count >= 3)
            {
                profileLoop = BuildOpenOrClosedHorizontalCurveLoop(rawBoundary, b.Ctx, level.ProjectElevation, b.ShortCurveTol, requireClosed: true);
                explicitVerts = new List<(double X, double Y)>();
                foreach (Curve c in profileLoop)
                {
                    var p0 = c.GetEndPoint(0);
                    explicitVerts.Add((p0.X, p0.Y));
                }
            }
            else
            {
                profileLoop = null;
            }

            var rampSpec = ComputeRampBoundaryAndSlope(
                curveStartFt,
                curveEndFt,
                defaultWidthFt,
                level.ProjectElevation,
                baseOffsetFt,
                topElevFt,
                explicitHeightFt,
                explicitSlopeTan,
                explicitVerts,
                explicitArrow);

            if (profileLoop == null)
            {
                profileLoop = new CurveLoop();
                foreach (var edge in rampSpec.BoundaryEdgesFt)
                {
                    profileLoop.Append(Line.CreateBound(
                        new XYZ(edge.Start.X, edge.Start.Y, level.ProjectElevation),
                        new XYZ(edge.End.X, edge.End.Y, level.ProjectElevation)));
                }
            }

            var slopeArrowLine = Line.CreateBound(
                new XYZ(rampSpec.SlopeArrowTailFt.X, rampSpec.SlopeArrowTailFt.Y, level.ProjectElevation),
                new XYZ(rampSpec.SlopeArrowHeadFt.X, rampSpec.SlopeArrowHeadFt.Y, level.ProjectElevation));

            bool recreated = false;
            if (existing?.Element != null)
            {
                if (b.Doc.GetElement(existing.Element.Id) != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                    b.Doc.Delete(existing.Element.Id);
                }
                recreated = true;
            }

            var created = Floor.Create(
                b.Doc,
                new List<CurveLoop> { profileLoop },
                floorType.Id,
                level.Id,
                false,
                slopeArrowLine,
                rampSpec.SlopeTan);

            created.get_Parameter(BuiltInParameter.FLOOR_HEIGHTABOVELEVEL_PARAM)?.Set(baseOffsetFt);
            ApplyRampDefaultIfcExport(b, created, el, syncKey);

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }
    }
}
