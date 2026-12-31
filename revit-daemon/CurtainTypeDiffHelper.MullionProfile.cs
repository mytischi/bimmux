using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed validator, curve/arc tessellator, template candidate finder, and orientation planner
    /// for custom curtain mullion profiles (ARC-240 / #119). Zero RevitAPI runtime dependency.
    /// </summary>
    internal static class CurtainMullionProfileHelper
    {
        private const double MinSegmentLenMm = 0.05;
        private const double ClosureTolMm = 1.0;
        private const double MinProfileAreaMm2 = 0.5;

        private static readonly string[] MullionProfileTemplateNames =
        {
            "Metric Profile-Mullion.rft",
            "Metric Profile - Mullion.rft",
            "Метрическая система, профиль - Импост.rft",
            "Метрическая система, профиль - импост.rft",
            "Metric Profile.rft",
            "Метрическая система, профиль.rft"
        };

        internal static bool HasIncomingCustomProfile(Dictionary<string, object> def)
        {
            if (def == null)
                return false;
            if (def.TryGetValue("profile_curves", out var cObj) && cObj is IList<object> cList && cList.Count > 0)
                return true;
            if (def.TryGetValue("profile_polygon", out var pObj) && pObj is IList<object> pList && pList.Count >= 3)
                return true;
            return false;
        }

        internal static bool TryComputeRectangularHalfWidthsMm(
            double widthMm,
            double offsetXMm,
            out double width1Mm,
            out double width2Mm)
        {
            width1Mm = widthMm * 0.5 + offsetXMm;
            width2Mm = widthMm * 0.5 - offsetXMm;
            return widthMm > 0.5 && width1Mm > 0.5 && width2Mm > 0.5;
        }

        internal static MullionProfileSpec BuildShiftedRectangleProfile(double widthMm, double depthMm, double offsetXMm)
        {
            double hw = widthMm * 0.5;
            double hd = depthMm * 0.5;
            var poly = new List<double[]>
            {
                new[] { offsetXMm - hw, -hd },
                new[] { offsetXMm + hw, -hd },
                new[] { offsetXMm + hw, hd },
                new[] { offsetXMm - hw, hd }
            };
            var curves = new List<MullionProfileCurve2d>(4);
            for (int i = 0; i < 4; i++)
            {
                curves.Add(new MullionProfileCurve2d
                {
                    Type = "line",
                    Start = poly[i],
                    End = poly[(i + 1) % 4]
                });
            }
            return FinalizeSpec(curves, poly);
        }

        internal static MullionProfileSpec ParseAndValidateMullionProfile(
            Dictionary<string, object> def,
            double shiftXMm = 0.0)
        {
            var empty = new MullionProfileSpec { IsValid = false };
            if (def == null)
            {
                empty.ValidationError = "Mullion definition is null.";
                return empty;
            }

            if (def.TryGetValue("profile_curves", out var rawCurvesObj) && rawCurvesObj is IList<object> rawCurves && rawCurves.Count > 0)
            {
                var curves = new List<MullionProfileCurve2d>();
                foreach (var item in rawCurves)
                {
                    if (!(item is Dictionary<string, object> seg))
                        return InvalidSpec("profile_curves contains a non-object item.");
                    string kind = (JsonCodec.GetString(seg, "type", "line") ?? "line").Trim().ToLowerInvariant();
                    if (!TryReadPoint2(seg, "start", out double[] s) || !TryReadPoint2(seg, "end", out double[] e))
                        return InvalidSpec($"profile_curves segment ({kind}) is missing valid 2D start/end coordinates.");

                    var sShifted = new[] { s[0] + shiftXMm, s[1] };
                    var eShifted = new[] { e[0] + shiftXMm, e[1] };
                    double chord = Dist2(sShifted, eShifted);
                    if (chord < MinSegmentLenMm)
                        continue;

                    if (kind == "arc")
                    {
                        if (!TryReadPoint2(seg, "mid", out double[] m))
                            return InvalidSpec("profile_curves arc segment is missing valid 2D mid coordinate.");
                        var mShifted = new[] { m[0] + shiftXMm, m[1] };
                        if (TryFitArc2d(sShifted, mShifted, eShifted, out _, out _, out _, out _))
                        {
                            curves.Add(new MullionProfileCurve2d
                            {
                                Type = "arc",
                                Start = sShifted,
                                Mid = mShifted,
                                End = eShifted
                            });
                        }
                        else
                        {
                            // Nearly collinear 3-point arc degrades cleanly to a line segment.
                            curves.Add(new MullionProfileCurve2d
                            {
                                Type = "line",
                                Start = sShifted,
                                End = eShifted
                            });
                        }
                    }
                    else if (kind == "line")
                    {
                        curves.Add(new MullionProfileCurve2d
                        {
                            Type = "line",
                            Start = sShifted,
                            End = eShifted
                        });
                    }
                    else
                    {
                        return InvalidSpec($"Unsupported profile_curves segment type '{kind}'.");
                    }
                }

                if (curves.Count < 2)
                    return InvalidSpec("profile_curves must contain at least 2 non-degenerate curve segments.");

                // Validate loop connectivity and closure.
                for (int i = 0; i < curves.Count; i++)
                {
                    var curr = curves[i];
                    var next = curves[(i + 1) % curves.Count];
                    double gap = Dist2(curr.End, next.Start);
                    if (gap > ClosureTolMm)
                    {
                        return InvalidSpec(string.Format(
                            CultureInfo.InvariantCulture,
                            "profile_curves loop is not closed between segment {0} and {1} (gap {2:F2} mm > {3:F1} mm).",
                            i, (i + 1) % curves.Count, gap, ClosureTolMm));
                    }
                    if (gap > 1e-6)
                    {
                        // Snap micro-gap for clean Revit closed CurveLoop creation.
                        next.Start = new[] { curr.End[0], curr.End[1] };
                    }
                }

                var poly = TessellateCurvesToPolygon(curves);
                return FinalizeSpec(curves, poly);
            }

            if (def.TryGetValue("profile_polygon", out var rawPolyObj) && rawPolyObj is IList<object> rawPoly && rawPoly.Count >= 3)
            {
                var pts = new List<double[]>();
                foreach (var item in rawPoly)
                {
                    if (!TryParsePoint2Obj(item, out double[] pt))
                        return InvalidSpec("profile_polygon contains an invalid 2D coordinate.");
                    var shifted = new[] { pt[0] + shiftXMm, pt[1] };
                    if (pts.Count == 0 || Dist2(pts[pts.Count - 1], shifted) >= MinSegmentLenMm)
                        pts.Add(shifted);
                }
                if (pts.Count >= 2 && Dist2(pts[0], pts[pts.Count - 1]) < MinSegmentLenMm)
                    pts.RemoveAt(pts.Count - 1);
                if (pts.Count < 3)
                    return InvalidSpec("profile_polygon must contain at least 3 distinct vertices.");

                var curves = new List<MullionProfileCurve2d>(pts.Count);
                for (int i = 0; i < pts.Count; i++)
                {
                    curves.Add(new MullionProfileCurve2d
                    {
                        Type = "line",
                        Start = pts[i],
                        End = pts[(i + 1) % pts.Count]
                    });
                }
                return FinalizeSpec(curves, pts);
            }

            empty.ValidationError = "No profile_curves or profile_polygon specified.";
            return empty;
        }

        internal static List<double[]> TessellateCurvesToPolygon(IReadOnlyList<MullionProfileCurve2d> curves)
        {
            var pts = new List<double[]>();
            void Push(double u, double v)
            {
                if (pts.Count > 0 && Math.Sqrt((pts[pts.Count - 1][0] - u) * (pts[pts.Count - 1][0] - u) + (pts[pts.Count - 1][1] - v) * (pts[pts.Count - 1][1] - v)) < 1e-3)
                    return;
                pts.Add(new[] { Math.Round(u, 3), Math.Round(v, 3) });
            }

            if (curves == null)
                return pts;

            foreach (var seg in curves)
            {
                if (seg?.Start == null || seg.End == null || seg.Start.Length < 2 || seg.End.Length < 2)
                    continue;
                Push(seg.Start[0], seg.Start[1]);
                if (string.Equals(seg.Type, "arc", StringComparison.OrdinalIgnoreCase) &&
                    seg.Mid != null && seg.Mid.Length >= 2 &&
                    TryFitArc2d(seg.Start, seg.Mid, seg.End, out double[] center, out double radius, out double startAng, out double sweep))
                {
                    int steps = Math.Max(4, Math.Min(64, (int)Math.Ceiling(Math.Abs(sweep) / (Math.PI / 16.0))));
                    for (int i = 1; i < steps; i++)
                    {
                        double a = startAng + sweep * ((double)i / steps);
                        Push(center[0] + radius * Math.Cos(a), center[1] + radius * Math.Sin(a));
                    }
                }
                Push(seg.End[0], seg.End[1]);
            }

            if (pts.Count >= 2 && Dist2(pts[0], pts[pts.Count - 1]) < 1e-2)
                pts.RemoveAt(pts.Count - 1);
            return pts;
        }

        internal static bool TryFitArc2d(
            double[] a,
            double[] b,
            double[] c,
            out double[] center,
            out double radius,
            out double startAng,
            out double sweep)
        {
            center = null;
            radius = 0.0;
            startAng = 0.0;
            sweep = 0.0;
            if (a == null || b == null || c == null || a.Length < 2 || b.Length < 2 || c.Length < 2)
                return false;

            double ax = a[0], ay = a[1];
            double bx = b[0], by = b[1];
            double cx = c[0], cy = c[1];
            double d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
            if (Math.Abs(d) < 1e-6)
                return false;

            double a2 = ax * ax + ay * ay;
            double b2 = bx * bx + by * by;
            double c2 = cx * cx + cy * cy;
            double ux = (a2 * (by - cy) + b2 * (cy - ay) + c2 * (ay - by)) / d;
            double uy = (a2 * (cx - bx) + b2 * (ax - cx) + c2 * (bx - ax)) / d;
            if (double.IsNaN(ux) || double.IsInfinity(ux) || double.IsNaN(uy) || double.IsInfinity(uy))
                return false;

            radius = Math.Sqrt((ax - ux) * (ax - ux) + (ay - uy) * (ay - uy));
            if (radius < 0.05 || radius > 1e7)
                return false;

            startAng = Math.Atan2(ay - uy, ax - ux);
            double midAng = Math.Atan2(by - uy, bx - ux);
            double endAng = Math.Atan2(cy - uy, cx - ux);

            double NormPos(double delta)
            {
                double r = delta % (2.0 * Math.PI);
                return r < 0.0 ? r + 2.0 * Math.PI : r;
            }

            double dMid = NormPos(midAng - startAng);
            double dEnd = NormPos(endAng - startAng);
            if (dEnd < 1e-6)
                return false;

            sweep = dMid < dEnd ? dEnd : dEnd - 2.0 * Math.PI;
            center = new[] { ux, uy };
            return Math.Abs(sweep) > 1e-4 && Math.Abs(sweep) < 2.0 * Math.PI - 1e-4;
        }

        internal static List<string> FindMullionProfileTemplateCandidates(
            string revitVersion,
            string appTemplatePath,
            string envOverride,
            string commonAppData)
        {
            var relPaths = new List<string>();
            foreach (var bn in MullionProfileTemplateNames)
            {
                relPaths.Add(bn);
                relPaths.Add(System.IO.Path.Combine("English", bn));
                relPaths.Add(System.IO.Path.Combine("Russian", bn));
            }

            var results = new List<string>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            void AddCandidate(string candidatePath)
            {
                if (string.IsNullOrWhiteSpace(candidatePath))
                    return;
                string normalized = candidatePath.Trim();
                if (IsImperialPath(normalized))
                    return;
                if (seen.Add(normalized))
                    results.Add(normalized);
            }

            void ExpandRoot(string rootPath)
            {
                if (string.IsNullOrWhiteSpace(rootPath))
                    return;
                string trimmed = rootPath.Trim();
                if (trimmed.EndsWith(".rft", StringComparison.OrdinalIgnoreCase))
                {
                    AddCandidate(trimmed);
                    return;
                }
                foreach (var rel in relPaths)
                    AddCandidate(System.IO.Path.Combine(trimmed, rel));
            }

            ExpandRoot(envOverride);
            ExpandRoot(appTemplatePath);
            if (!string.IsNullOrWhiteSpace(commonAppData))
            {
                string ver = string.IsNullOrWhiteSpace(revitVersion) ? "2024" : revitVersion.Trim();
                ExpandRoot(System.IO.Path.Combine(commonAppData.Trim(), "Autodesk", $"RVT {ver}", "Family Templates"));
            }

            return results;
        }

        internal static string BuildProfileFamilyName(string mullionTypeName)
        {
            string raw = string.IsNullOrWhiteSpace(mullionTypeName) ? "Custom" : mullionTypeName.Trim();
            var chars = new char[raw.Length];
            for (int i = 0; i < raw.Length; i++)
            {
                char ch = raw[i];
                bool forbidden = ch == '\\' || ch == ':' || ch == '{' || ch == '}' || ch == '[' || ch == ']' ||
                                 ch == '|' || ch == ';' || ch == '<' || ch == '>' || ch == '?' || ch == '`' ||
                                 ch == '~' || ch == '/' || ch == '*' || ch == '"';
                chars[i] = forbidden ? '_' : ch;
            }
            string clean = new string(chars).Trim();
            if (clean.Length > 48)
                clean = clean.Substring(0, 48).TrimEnd();
            return "bimmux_MullionProfile_" + clean;
        }

        /// <summary>
        /// Splits a full 2D circle into two closed semicircular 3-point arcs (CCW).
        /// </summary>
        internal static List<MullionProfileCurve2d> SplitFullCircleToTwoArcs(double centerU, double centerV, double radiusMm)
        {
            if (double.IsNaN(centerU) || double.IsInfinity(centerU) ||
                double.IsNaN(centerV) || double.IsInfinity(centerV) ||
                double.IsNaN(radiusMm) || double.IsInfinity(radiusMm) ||
                radiusMm < MinSegmentLenMm)
            {
                return new List<MullionProfileCurve2d>();
            }
            return new List<MullionProfileCurve2d>(2)
            {
                new MullionProfileCurve2d
                {
                    Type = "arc",
                    Start = new[] { Math.Round(centerU + radiusMm, 3), Math.Round(centerV, 3) },
                    Mid = new[] { Math.Round(centerU, 3), Math.Round(centerV + radiusMm, 3) },
                    End = new[] { Math.Round(centerU - radiusMm, 3), Math.Round(centerV, 3) }
                },
                new MullionProfileCurve2d
                {
                    Type = "arc",
                    Start = new[] { Math.Round(centerU - radiusMm, 3), Math.Round(centerV, 3) },
                    Mid = new[] { Math.Round(centerU, 3), Math.Round(centerV - radiusMm, 3) },
                    End = new[] { Math.Round(centerU + radiusMm, 3), Math.Round(centerV, 3) }
                }
            };
        }

        private static MullionProfileCurve2d CloneCurve(MullionProfileCurve2d c, bool reverse)
        {
            var s = reverse ? c.End : c.Start;
            var e = reverse ? c.Start : c.End;
            return new MullionProfileCurve2d
            {
                Type = c.Type,
                Start = new[] { s[0], s[1] },
                Mid = c.Mid != null ? new[] { c.Mid[0], c.Mid[1] } : null,
                End = new[] { e[0], e[1] }
            };
        }

        /// <summary>
        /// Chains unordered, arbitrarily directed 2D line/arc segments into a closed, head-to-tail,
        /// CCW-oriented curve loop starting deterministically at the lexicographically smallest vertex.
        /// Returns null when the segments cannot form a closed loop within <paramref name="tolMm"/>.
        /// </summary>
        internal static List<MullionProfileCurve2d> ChainAndOrientCurveLoop(
            IReadOnlyList<MullionProfileCurve2d> rawCurves,
            double tolMm = ClosureTolMm)
        {
            if (rawCurves == null || rawCurves.Count < 2)
                return null;

            var usable = new List<MullionProfileCurve2d>(rawCurves.Count);
            foreach (var c in rawCurves)
            {
                if (c?.Start == null || c.End == null || c.Start.Length < 2 || c.End.Length < 2)
                    continue;
                if (Dist2(c.Start, c.End) < MinSegmentLenMm)
                    continue;
                usable.Add(CloneCurve(c, reverse: false));
            }
            if (usable.Count < 2)
                return null;

            var used = new bool[usable.Count];
            var ordered = new List<MullionProfileCurve2d>(usable.Count) { usable[0] };
            used[0] = true;

            for (int step = 1; step < usable.Count; step++)
            {
                var curEnd = ordered[ordered.Count - 1].End;
                int bestIdx = -1;
                bool bestRev = false;
                double bestDist = double.MaxValue;
                for (int i = 0; i < usable.Count; i++)
                {
                    if (used[i]) continue;
                    double ds = Dist2(curEnd, usable[i].Start);
                    if (ds < bestDist)
                    {
                        bestDist = ds;
                        bestIdx = i;
                        bestRev = false;
                    }
                    double de = Dist2(curEnd, usable[i].End);
                    if (de < bestDist)
                    {
                        bestDist = de;
                        bestIdx = i;
                        bestRev = true;
                    }
                }
                if (bestIdx < 0 || bestDist > tolMm)
                    return null;

                used[bestIdx] = true;
                var next = CloneCurve(usable[bestIdx], bestRev);
                if (bestDist > 1e-6)
                    next.Start = new[] { curEnd[0], curEnd[1] };
                ordered.Add(next);
            }

            double closeGap = Dist2(ordered[ordered.Count - 1].End, ordered[0].Start);
            if (closeGap > tolMm)
                return null;
            if (closeGap > 1e-6)
                ordered[ordered.Count - 1].End = new[] { ordered[0].Start[0], ordered[0].Start[1] };

            // Ensure consistent CCW orientation (positive signed area).
            var poly = TessellateCurvesToPolygon(ordered);
            if (poly.Count < 3)
                return null;
            double area2 = 0.0;
            for (int i = 0; i < poly.Count; i++)
            {
                var a = poly[i];
                var b = poly[(i + 1) % poly.Count];
                area2 += a[0] * b[1] - b[0] * a[1];
            }
            if (Math.Abs(area2) * 0.5 < MinProfileAreaMm2)
                return null;
            if (area2 < 0.0)
            {
                var reversed = new List<MullionProfileCurve2d>(ordered.Count);
                for (int i = ordered.Count - 1; i >= 0; i--)
                    reversed.Add(CloneCurve(ordered[i], reverse: true));
                ordered = reversed;
            }

            // Canonical rotation: start at the curve whose Start has minimum (u, v).
            int startIdx = 0;
            for (int i = 1; i < ordered.Count; i++)
            {
                var a = ordered[i].Start;
                var b = ordered[startIdx].Start;
                if (a[0] < b[0] - 1e-4 || (Math.Abs(a[0] - b[0]) <= 1e-4 && a[1] < b[1] - 1e-4))
                    startIdx = i;
            }
            if (startIdx > 0)
            {
                var rotated = new List<MullionProfileCurve2d>(ordered.Count);
                for (int i = 0; i < ordered.Count; i++)
                    rotated.Add(ordered[(startIdx + i) % ordered.Count]);
                ordered = rotated;
            }

            return ordered;
        }

        /// <summary>
        /// Compares an existing custom Revit profile against an expected (already offset_x-shifted) IR profile.
        /// Invariant to cyclic start vertex and loop winding while catching shape, arc, and offset_x edits.
        /// </summary>
        internal static bool ProfilesMatch(
            IReadOnlyList<MullionProfileCurve2d> actualCurves,
            IReadOnlyList<double[]> actualPoly,
            MullionProfileSpec expected,
            double tolMm,
            out string diffReason)
        {
            diffReason = null;
            if (expected == null || !expected.IsValid)
                return true;

            var actPoly = (actualPoly != null && actualPoly.Count >= 3)
                ? actualPoly
                : TessellateCurvesToPolygon(actualCurves);
            if (actPoly == null || actPoly.Count < 3)
            {
                diffReason = "Revit profile has no valid closed geometry vs IR custom profile";
                return false;
            }

            double actMinU = double.MaxValue, actMaxU = double.MinValue;
            double actMinV = double.MaxValue, actMaxV = double.MinValue;
            double actArea2 = 0.0;
            for (int i = 0; i < actPoly.Count; i++)
            {
                var a = actPoly[i];
                var b = actPoly[(i + 1) % actPoly.Count];
                actArea2 += a[0] * b[1] - b[0] * a[1];
                if (a[0] < actMinU) actMinU = a[0];
                if (a[0] > actMaxU) actMaxU = a[0];
                if (a[1] < actMinV) actMinV = a[1];
                if (a[1] > actMaxV) actMaxV = a[1];
            }
            double actArea = Math.Abs(actArea2) * 0.5;

            if (Math.Abs(actMinU - expected.MinU) > tolMm ||
                Math.Abs(actMaxU - expected.MaxU) > tolMm ||
                Math.Abs(actMinV - expected.MinV) > tolMm ||
                Math.Abs(actMaxV - expected.MaxV) > tolMm)
            {
                diffReason = string.Format(
                    CultureInfo.InvariantCulture,
                    "profile bounds differ: Revit=[{0:F1}..{1:F1}, {2:F1}..{3:F1}] mm vs IR=[{4:F1}..{5:F1}, {6:F1}..{7:F1}] mm",
                    actMinU, actMaxU, actMinV, actMaxV, expected.MinU, expected.MaxU, expected.MinV, expected.MaxV);
                return false;
            }

            double areaTol = Math.Max(2.0, expected.AreaMm2 * 0.01);
            if (Math.Abs(actArea - expected.AreaMm2) > areaTol)
            {
                diffReason = string.Format(
                    CultureInfo.InvariantCulture,
                    "profile area differs: Revit={0:F1} mm^2 vs IR={1:F1} mm^2",
                    actArea, expected.AreaMm2);
                return false;
            }

            if (actualCurves != null && actualCurves.Count > 0 && expected.Curves != null && expected.Curves.Count > 0)
            {
                bool actHasArc = actualCurves.Any(c => string.Equals(c.Type, "arc", StringComparison.OrdinalIgnoreCase));
                bool expHasArc = expected.Curves.Any(c => string.Equals(c.Type, "arc", StringComparison.OrdinalIgnoreCase));
                if (actHasArc != expHasArc)
                {
                    diffReason = actHasArc
                        ? "Revit profile has arc segments vs IR straight polygon profile"
                        : "Revit profile has only straight segments vs IR arc profile";
                    return false;
                }
            }

            double maxDist = Math.Max(
                MaxVertexToPolygonEdgeDist(actPoly, expected.Polygon),
                MaxVertexToPolygonEdgeDist(expected.Polygon, actPoly));
            if (maxDist > tolMm)
            {
                diffReason = string.Format(
                    CultureInfo.InvariantCulture,
                    "profile contour deviates by {0:F1} mm (tolerance {1:F1} mm)",
                    maxDist, tolMm);
                return false;
            }

            return true;
        }

        private static double MaxVertexToPolygonEdgeDist(IReadOnlyList<double[]> pts, IReadOnlyList<double[]> poly)
        {
            double worst = 0.0;
            for (int i = 0; i < pts.Count; i++)
            {
                var p = pts[i];
                double best = double.MaxValue;
                for (int j = 0; j < poly.Count; j++)
                {
                    double d = PointToSegmentDist2(p, poly[j], poly[(j + 1) % poly.Count]);
                    if (d < best) best = d;
                }
                if (best > worst) worst = best;
            }
            return worst;
        }

        private static double PointToSegmentDist2(double[] p, double[] a, double[] b)
        {
            double abx = b[0] - a[0];
            double aby = b[1] - a[1];
            double lenSq = abx * abx + aby * aby;
            if (lenSq < 1e-12)
                return Dist2(p, a);
            double t = ((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / lenSq;
            if (t < 0.0) t = 0.0;
            else if (t > 1.0) t = 1.0;
            double px = a[0] + t * abx;
            double py = a[1] + t * aby;
            double dx = p[0] - px;
            double dy = p[1] - py;
            return Math.Sqrt(dx * dx + dy * dy);
        }

        internal static MullionOrientationPlan PlanMullionOrientation(
            double? desiredRotationDeg,
            bool desiredMirrored,
            bool canFlipWorkPlane,
            bool canFlipFacing,
            bool canFlipHand,
            bool isWorkPlaneFlipped,
            bool isFacingFlipped,
            bool isHandFlipped,
            bool hasWritableAngleParam,
            double? currentAngleDeg,
            double typeAngleDeg = 0.0)
        {
            var plan = new MullionOrientationPlan();
            var issues = new List<string>();

            bool currentlyMirrored = isWorkPlaneFlipped || isFacingFlipped || isHandFlipped;
            if (desiredMirrored != currentlyMirrored)
            {
                if (!desiredMirrored)
                {
                    // Reset whichever axis is currently flipped so un-mirroring restores default orientation.
                    if (isWorkPlaneFlipped && canFlipWorkPlane)
                        plan.FlipWorkPlane = true;
                    else if (isFacingFlipped && canFlipFacing)
                        plan.FlipFacing = true;
                    else if (isHandFlipped && canFlipHand)
                        plan.FlipHand = true;
                    else
                    {
                        plan.UnsupportedFlip = true;
                        issues.Add("Revit Mullion family does not expose a flip control to reset its mirrored state.");
                    }
                }
                else
                {
                    if (canFlipWorkPlane)
                        plan.FlipWorkPlane = true;
                    else if (canFlipFacing)
                        plan.FlipFacing = true;
                    else if (canFlipHand)
                        plan.FlipHand = true;
                    else
                    {
                        plan.UnsupportedFlip = true;
                        issues.Add("Revit Mullion family does not expose work-plane, facing, or hand flip controls.");
                    }
                }
            }

            // Canonical contract: rotation_deg is the absolute per-segment profile angle in degrees
            // (overriding typeAngleDeg when specified; null resets back to typeAngleDeg).
            double targetAngleDeg = (desiredRotationDeg.HasValue && !double.IsNaN(desiredRotationDeg.Value) && !double.IsInfinity(desiredRotationDeg.Value))
                ? desiredRotationDeg.Value
                : typeAngleDeg;
            double normTarget = NormalizeAngleDeg(targetAngleDeg);
            double cur = NormalizeAngleDeg(currentAngleDeg ?? typeAngleDeg);
            if (Math.Abs(NormalizeAngleDeg(normTarget - cur)) > 0.05)
            {
                if (hasWritableAngleParam)
                {
                    plan.SetAngleDeg = normTarget;
                }
                else if (desiredRotationDeg.HasValue)
                {
                    plan.UnsupportedRotation = true;
                    issues.Add(string.Format(
                        CultureInfo.InvariantCulture,
                        "Per-segment rotation ({0:F1} deg) is not writable on this Revit Mullion instance (Angle is type-driven on standard mullions).",
                        normTarget));
                }
            }

            if (issues.Count > 0)
                plan.Diagnostic = string.Join(" ", issues);

            return plan;
        }

        internal static List<object> CurvesToIrList(IReadOnlyList<MullionProfileCurve2d> curves)
        {
            var list = new List<object>();
            if (curves == null)
                return list;
            foreach (var c in curves)
            {
                if (c?.Start == null || c.End == null || c.Start.Length < 2 || c.End.Length < 2)
                    continue;
                var obj = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = string.Equals(c.Type, "arc", StringComparison.OrdinalIgnoreCase) ? "arc" : "line",
                    ["start"] = new List<object> { Math.Round(c.Start[0], 3), Math.Round(c.Start[1], 3) }
                };
                if (string.Equals(c.Type, "arc", StringComparison.OrdinalIgnoreCase) && c.Mid != null && c.Mid.Length >= 2)
                    obj["mid"] = new List<object> { Math.Round(c.Mid[0], 3), Math.Round(c.Mid[1], 3) };
                obj["end"] = new List<object> { Math.Round(c.End[0], 3), Math.Round(c.End[1], 3) };
                list.Add(obj);
            }
            return list;
        }

        internal static List<object> PolygonToIrList(IReadOnlyList<double[]> polygon)
        {
            var list = new List<object>();
            if (polygon == null)
                return list;
            foreach (var p in polygon)
            {
                if (p == null || p.Length < 2)
                    continue;
                list.Add(new List<object> { Math.Round(p[0], 3), Math.Round(p[1], 3) });
            }
            return list;
        }

        private static MullionProfileSpec FinalizeSpec(List<MullionProfileCurve2d> curves, List<double[]> poly)
        {
            if (poly == null || poly.Count < 3)
                return InvalidSpec("Mullion profile tessellation produced fewer than 3 points.");

            double area2 = 0.0;
            double minU = double.MaxValue, maxU = double.MinValue;
            double minV = double.MaxValue, maxV = double.MinValue;
            for (int i = 0; i < poly.Count; i++)
            {
                var a = poly[i];
                var b = poly[(i + 1) % poly.Count];
                area2 += a[0] * b[1] - b[0] * a[1];
                if (a[0] < minU) minU = a[0];
                if (a[0] > maxU) maxU = a[0];
                if (a[1] < minV) minV = a[1];
                if (a[1] > maxV) maxV = a[1];
            }
            double area = Math.Abs(area2) * 0.5;
            if (area < MinProfileAreaMm2)
                return InvalidSpec(string.Format(CultureInfo.InvariantCulture, "Mullion profile enclosed area ({0:F3} mm^2) is too small.", area));

            return new MullionProfileSpec
            {
                Curves = curves,
                Polygon = poly,
                MinU = minU,
                MaxU = maxU,
                MinV = minV,
                MaxV = maxV,
                AreaMm2 = area,
                IsValid = true
            };
        }

        private static MullionProfileSpec InvalidSpec(string error) =>
            new MullionProfileSpec { IsValid = false, ValidationError = error };

        private static bool TryReadPoint2(Dictionary<string, object> obj, string key, out double[] pt)
        {
            pt = null;
            return obj != null && obj.TryGetValue(key, out var raw) && TryParsePoint2Obj(raw, out pt);
        }

        private static bool TryParsePoint2Obj(object raw, out double[] pt)
        {
            pt = null;
            if (!(raw is IList<object> arr) || arr.Count < 2)
                return false;
            try
            {
                double u = Convert.ToDouble(arr[0], CultureInfo.InvariantCulture);
                double v = Convert.ToDouble(arr[1], CultureInfo.InvariantCulture);
                if (double.IsNaN(u) || double.IsInfinity(u) || double.IsNaN(v) || double.IsInfinity(v))
                    return false;
                pt = new[] { u, v };
                return true;
            }
            catch
            {
                return false;
            }
        }

        private static double Dist2(double[] a, double[] b)
        {
            double dx = a[0] - b[0];
            double dy = a[1] - b[1];
            return Math.Sqrt(dx * dx + dy * dy);
        }

        private static double NormalizeAngleDeg(double deg)
        {
            double a = deg % 360.0;
            if (a >= 180.0) a -= 360.0;
            if (a < -180.0) a += 360.0;
            return a;
        }

        private static bool IsImperialPath(string path)
        {
            if (string.IsNullOrWhiteSpace(path))
                return false;
            var segs = path.Split(new[] { '\\', '/' }, StringSplitOptions.RemoveEmptyEntries);
            foreach (var seg in segs)
            {
                if (seg.Equals("English-Imperial", StringComparison.OrdinalIgnoreCase) ||
                    seg.Equals("English_I", StringComparison.OrdinalIgnoreCase) ||
                    seg.IndexOf("Imperial", StringComparison.OrdinalIgnoreCase) >= 0)
                {
                    return true;
                }
            }
            return false;
        }
    }
}
