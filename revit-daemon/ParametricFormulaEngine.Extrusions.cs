using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Text;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed polygon/arc extrusion evaluation, loop chaining, and exact curve-loop area/volume helpers.
    /// </summary>
    internal static partial class ParametricFormulaEngine
    {
        internal sealed class EvaluatedPolygonExtrusion
        {
            public string Plane { get; set; } = "xy";
            public List<List<(double U, double V)>> LoopsMm { get; set; } = new List<List<(double U, double V)>>();
            /// <summary>
            /// Optional exact 2D curve loops (outer loop at index 0, inner void/hole loops at indices 1..N)
            /// preserving true circular arcs (with full circles pre-split into two 180-deg arcs) for native
            /// Revit <c>Arc.Create(start, end, mid)</c> extrusion sketches.
            /// </summary>
            public List<List<EvaluatedSketchCurve2D>> CurveLoops { get; set; }
            public bool HasExactCurves => CurveLoops != null && CurveLoops.Count > 0;
            public double FromMm { get; set; }
            public double ToMm { get; set; }
            public double MinXMm { get; set; }
            public double MaxXMm { get; set; }
            public double MinYMm { get; set; }
            public double MaxYMm { get; set; }
            public double MinZMm { get; set; }
            public double MaxZMm { get; set; }
        }

        internal static (double X, double Y, double Z) MapPlaneUvw(string plane, double u, double v, double w)
        {
            switch ((plane ?? "xy").Trim().ToLowerInvariant())
            {
                case "xz":
                    return (u, -w, v);
                case "yz":
                    return (w, u, v);
                default:
                    return (u, v, w);
            }
        }

        /// <summary>
        /// Projects a 2D extrusion sketch point <c>(uMm, vMm)</c> onto the Revit 3D sketch plane
        /// (<c>xy</c>, <c>xz</c>, or <c>yz</c>) in millimeters, applying window <paramref name="sillMm"/>
        /// to vertical planes (<c>xz</c>/<c>yz</c>). For <c>xy</c>, sill offset is carried by
        /// extrusion <c>StartOffset</c>/<c>EndOffset</c>.
        /// </summary>
        internal static (double X, double Y, double Z) ProjectExtrusionSketchPoint3DMm(
            string plane, double uMm, double vMm, double sillMm)
        {
            switch ((plane ?? "xy").Trim().ToLowerInvariant())
            {
                case "xz":
                    return (uMm, 0.0, vMm + sillMm);
                case "yz":
                    return (0.0, uMm, vMm + sillMm);
                default:
                    return (uMm, vMm, 0.0);
            }
        }

        /// <summary>
        /// Projects a 2D blend contour point <c>(uMm, vMm)</c> at normal elevation <paramref name="wMm"/>
        /// onto 3D Revit coordinates in millimeters for <c>xy</c>, <c>xz</c>, or <c>yz</c>.
        /// </summary>
        internal static (double X, double Y, double Z) ProjectBlendSketchPoint3DMm(
            string plane, double uMm, double vMm, double wMm, double sillMm)
        {
            string p = (plane ?? "xy").Trim().ToLowerInvariant();
            double vAdj = p == "xy" ? vMm : (vMm + sillMm);
            double wAdj = p == "xy" ? (wMm + sillMm) : wMm;
            return MapPlaneUvw(p, uMm, vAdj, wAdj);
        }

        private static double WrapPos2Pi(double rad)
        {
            const double twoPi = 2.0 * Math.PI;
            double r = rad % twoPi;
            if (r < 0.0) r += twoPi;
            return r;
        }

        /// <summary>
        /// Validates a 3-point circular arc <c>(start, mid, end)</c> in 2D sketch-plane mm:
        /// checks finite coordinates, minimum chord/sub-chord length (protecting against Revit's
        /// ShortCurveTolerance and coincident endpoints), sagitta sanity (marking near-collinear
        /// micro-arcs via <paramref name="isCollinear"/> so callers can cleanly emit a line),
        /// and computes exact radius and signed sweep angle (CCW positive, CW negative).
        /// </summary>
        internal static bool ValidateArcSegment2D(
            double su, double sv,
            double mu, double mv,
            double eu, double ev,
            double minChordMm,
            double minSagittaMm,
            out double radiusMm,
            out double sweepDeg,
            out bool isCollinear,
            out string error)
        {
            radiusMm = 0.0;
            sweepDeg = 0.0;
            isCollinear = false;
            error = null;

            if (double.IsNaN(su) || double.IsInfinity(su) ||
                double.IsNaN(sv) || double.IsInfinity(sv) ||
                double.IsNaN(mu) || double.IsInfinity(mu) ||
                double.IsNaN(mv) || double.IsInfinity(mv) ||
                double.IsNaN(eu) || double.IsInfinity(eu) ||
                double.IsNaN(ev) || double.IsInfinity(ev))
            {
                error = "arc contains non-finite coordinates";
                return false;
            }

            double dx = eu - su;
            double dy = ev - sv;
            double chord = Math.Sqrt(dx * dx + dy * dy);
            if (chord < minChordMm)
            {
                error = $"arc chord ({chord:F3} mm) is shorter than minimum ({minChordMm:F3} mm)";
                return false;
            }

            double dStartMid = Math.Sqrt((mu - su) * (mu - su) + (mv - sv) * (mv - sv));
            double dMidEnd = Math.Sqrt((eu - mu) * (eu - mu) + (ev - mv) * (ev - mv));
            if (dStartMid < minChordMm || dMidEnd < minChordMm)
            {
                error = "arc midpoint coincides with an endpoint";
                return false;
            }

            double cross2 = dx * (mv - sv) - dy * (mu - su);
            double sagitta = Math.Abs(cross2) / chord;
            if (sagitta < minSagittaMm)
            {
                isCollinear = true;
                return true;
            }

            double ax = su, ay = sv;
            double bx = mu, by = mv;
            double cxp = eu, cyp = ev;
            double d = 2.0 * (ax * (by - cyp) + bx * (cyp - ay) + cxp * (ay - by));
            if (Math.Abs(d) < 1e-9)
            {
                isCollinear = true;
                return true;
            }

            double a2 = ax * ax + ay * ay;
            double b2 = bx * bx + by * by;
            double c2 = cxp * cxp + cyp * cyp;
            double centerU = (a2 * (by - cyp) + b2 * (cyp - ay) + c2 * (ay - by)) / d;
            double centerV = (a2 * (cxp - bx) + b2 * (ax - cxp) + c2 * (bx - ax)) / d;
            double r = Math.Sqrt((ax - centerU) * (ax - centerU) + (ay - centerV) * (ay - centerV));
            if (double.IsNaN(r) || double.IsInfinity(r) || r < minChordMm * 0.5 || r > 1e9)
            {
                error = $"arc circumradius ({r:F3} mm) is out of valid bounds";
                return false;
            }

            double aStart = Math.Atan2(sv - centerV, su - centerU);
            double aMid = Math.Atan2(mv - centerV, mu - centerU);
            double aEnd = Math.Atan2(ev - centerV, eu - centerU);
            double dMidCcw = WrapPos2Pi(aMid - aStart);
            double dEndCcw = WrapPos2Pi(aEnd - aStart);
            double sweepRad = dMidCcw < dEndCcw ? dEndCcw : -(2.0 * Math.PI - dEndCcw);
            double sDeg = sweepRad * 180.0 / Math.PI;
            if (Math.Abs(sDeg) < 1e-3 || Math.Abs(sDeg) >= 359.999)
            {
                error = $"arc sweep ({sDeg:F3} deg) is degenerate";
                return false;
            }

            radiusMm = r;
            sweepDeg = sDeg;
            return true;
        }

        /// <summary>
        /// Splits a full 360-degree circle into two 180-degree CCW circular arcs so Revit
        /// <c>Arc.Create(start, end, mid)</c> never receives coincident endpoints.
        /// </summary>
        internal static List<EvaluatedSketchCurve2D> SplitCircleToTwoArcs2D(
            double cu, double cv, double radiusMm, double minRadiusMm = 0.5)
        {
            if (double.IsNaN(cu) || double.IsInfinity(cu) ||
                double.IsNaN(cv) || double.IsInfinity(cv) ||
                double.IsNaN(radiusMm) || double.IsInfinity(radiusMm) ||
                radiusMm < minRadiusMm)
            {
                return null;
            }

            return new List<EvaluatedSketchCurve2D>(2)
            {
                new EvaluatedSketchCurve2D
                {
                    Kind = "arc",
                    StartU = cu + radiusMm,
                    StartV = cv,
                    MidU = cu,
                    MidV = cv + radiusMm,
                    EndU = cu - radiusMm,
                    EndV = cv,
                    TurnDeg = 180.0
                },
                new EvaluatedSketchCurve2D
                {
                    Kind = "arc",
                    StartU = cu - radiusMm,
                    StartV = cv,
                    MidU = cu,
                    MidV = cv - radiusMm,
                    EndU = cu + radiusMm,
                    EndV = cv,
                    TurnDeg = 180.0
                }
            };
        }

        internal enum RevitArcBuildKind
        {
            Invalid,
            LineFallback,
            Arc
        }

        /// <summary>
        /// Pure-managed decision helper for Revit <c>CurveArray</c> construction: classifies an
        /// evaluated 2D circular arc as <see cref="RevitArcBuildKind.Arc"/> (safe for
        /// <c>Arc.Create(p0, p1, pm)</c>), <see cref="RevitArcBuildKind.LineFallback"/> (chord
        /// exceeds <paramref name="shortTolMm"/> so <c>Line.CreateBound(p0, p1)</c> is valid,
        /// but either sub-chord is &lt;= <paramref name="shortTolMm"/> or the arc is near-collinear),
        /// or <see cref="RevitArcBuildKind.Invalid"/> (non-finite or chord &lt;= <paramref name="shortTolMm"/>).
        /// </summary>
        internal static RevitArcBuildKind ClassifyArcForRevit(
            double su, double sv,
            double mu, double mv,
            double eu, double ev,
            double shortTolMm,
            out string error)
        {
            error = null;
            if (double.IsNaN(su) || double.IsInfinity(su) ||
                double.IsNaN(sv) || double.IsInfinity(sv) ||
                double.IsNaN(mu) || double.IsInfinity(mu) ||
                double.IsNaN(mv) || double.IsInfinity(mv) ||
                double.IsNaN(eu) || double.IsInfinity(eu) ||
                double.IsNaN(ev) || double.IsInfinity(ev))
            {
                error = "arc contains non-finite coordinates";
                return RevitArcBuildKind.Invalid;
            }

            double dx = eu - su;
            double dy = ev - sv;
            double chord = Math.Sqrt(dx * dx + dy * dy);
            if (chord <= shortTolMm)
            {
                error = $"arc chord ({chord:F3} mm) is shorter than ShortCurveTolerance ({shortTolMm:F3} mm)";
                return RevitArcBuildKind.Invalid;
            }

            double dStartMid = Math.Sqrt((mu - su) * (mu - su) + (mv - sv) * (mv - sv));
            double dMidEnd = Math.Sqrt((eu - mu) * (eu - mu) + (ev - mv) * (ev - mv));
            if (dStartMid <= shortTolMm || dMidEnd <= shortTolMm)
            {
                return RevitArcBuildKind.LineFallback;
            }

            if (!ValidateArcSegment2D(
                su, sv, mu, mv, eu, ev,
                minChordMm: shortTolMm,
                minSagittaMm: Math.Max(1e-3, shortTolMm * 0.1),
                out _, out _, out bool isCollinear, out error))
            {
                return RevitArcBuildKind.Invalid;
            }

            return isCollinear ? RevitArcBuildKind.LineFallback : RevitArcBuildKind.Arc;
        }

        /// <summary>
        /// Exact signed area (mm^2) of a closed 2D curve loop made of lines, circular arcs,
        /// and elliptical arcs via Green's theorem: polygonal chord shoelace plus exact circular
        /// segment areas <c>0.5 * R^2 * (theta - sin(theta))</c> and elliptical segment areas
        /// <c>0.5 * Rx * Ry * (dTheta - sin(dTheta))</c>. Positive = CCW, negative = CW.
        /// </summary>
        internal static double ComputeExactCurveLoopSignedAreaMm2(IReadOnlyList<EvaluatedSketchCurve2D> loop)
        {
            if (loop == null || loop.Count == 0)
                return 0.0;

            double area = 0.0;
            foreach (var c in loop)
            {
                area += 0.5 * (c.StartU * c.EndV - c.EndU * c.StartV);
                if (c.Kind == "arc")
                {
                    if (ValidateArcSegment2D(
                        c.StartU, c.StartV, c.MidU, c.MidV, c.EndU, c.EndV,
                        minChordMm: 1e-4, minSagittaMm: 1e-6,
                        out double r, out double sweepDeg, out bool isCollinear, out _) && !isCollinear)
                    {
                        double theta = sweepDeg * Math.PI / 180.0;
                        area += 0.5 * r * r * (theta - Math.Sin(theta));
                    }
                }
                else if (c.Kind == "elliptical_arc" && c.RxMm > 0.0 && c.RyMm > 0.0)
                {
                    double dTheta = (c.EndDeg - c.StartDeg) * Math.PI / 180.0;
                    if (!double.IsNaN(dTheta) && !double.IsInfinity(dTheta) && Math.Abs(dTheta) > 1e-9)
                    {
                        area += 0.5 * c.RxMm * c.RyMm * (dTheta - Math.Sin(dTheta));
                    }
                }
            }
            return area;
        }

        /// <summary>
        /// Pure-managed exact cross-section net area (mm^2, outer minus void/hole loops) and
        /// extrusion volume (mm^3) for an <see cref="EvaluatedPolygonExtrusion"/>.
        /// </summary>
        internal static bool TryComputeExtrusionAreaAndVolumeMm(
            EvaluatedPolygonExtrusion evalPoly,
            out double netAreaMm2,
            out double volumeMm3)
        {
            netAreaMm2 = 0.0;
            volumeMm3 = 0.0;
            if (evalPoly == null)
                return false;
            double depthMm = Math.Abs(evalPoly.ToMm - evalPoly.FromMm);
            if (depthMm <= 1e-6)
                return false;

            if (evalPoly.HasExactCurves)
            {
                double outerArea = Math.Abs(ComputeExactCurveLoopSignedAreaMm2(evalPoly.CurveLoops[0]));
                double holesArea = 0.0;
                for (int i = 1; i < evalPoly.CurveLoops.Count; i++)
                    holesArea += Math.Abs(ComputeExactCurveLoopSignedAreaMm2(evalPoly.CurveLoops[i]));
                netAreaMm2 = outerArea - holesArea;
            }
            else if (evalPoly.LoopsMm != null && evalPoly.LoopsMm.Count > 0)
            {
                double outerArea = Math.Abs(SignedArea2D(evalPoly.LoopsMm[0]));
                double holesArea = 0.0;
                for (int i = 1; i < evalPoly.LoopsMm.Count; i++)
                    holesArea += Math.Abs(SignedArea2D(evalPoly.LoopsMm[i]));
                netAreaMm2 = outerArea - holesArea;
            }
            else
            {
                return false;
            }

            if (netAreaMm2 <= 1e-3)
                return false;
            volumeMm3 = netAreaMm2 * depthMm;
            return true;
        }

        private static List<(double U, double V)> SampleEvaluatedLoopDense2D(List<EvaluatedSketchCurve2D> loop)
        {
            var pts = new List<(double U, double V)>();
            foreach (var c in loop)
            {
                pts.Add((c.StartU, c.StartV));
                if (c.Kind == "arc")
                {
                    if (ValidateArcSegment2D(
                        c.StartU, c.StartV, c.MidU, c.MidV, c.EndU, c.EndV,
                        minChordMm: 1e-4, minSagittaMm: 1e-6,
                        out double r, out double sweepDeg, out bool isCollinear, out _) && !isCollinear)
                    {
                        double dx = c.EndU - c.StartU;
                        double dy = c.EndV - c.StartV;
                        double chord = Math.Sqrt(dx * dx + dy * dy);
                        double theta = sweepDeg * Math.PI / 180.0;
                        double half = theta * 0.5;
                        double lx = -dy / chord;
                        double ly = dx / chord;
                        double dLeft = Math.Abs(Math.Abs(half) - Math.PI * 0.5) < 1e-9
                            ? 0.0
                            : (chord * 0.5) / Math.Tan(half);
                        double cx = 0.5 * (c.StartU + c.EndU) + lx * dLeft;
                        double cy = 0.5 * (c.StartV + c.EndV) + ly * dLeft;
                        double a0 = Math.Atan2(c.StartV - cy, c.StartU - cx);
                        const int steps = 16;
                        for (int k = 1; k < steps; k++)
                        {
                            double a = a0 + theta * (k / (double)steps);
                            pts.Add((cx + r * Math.Cos(a), cy + r * Math.Sin(a)));
                        }
                    }
                    else
                    {
                        pts.Add((c.MidU, c.MidV));
                    }
                }
                else if (c.Kind == "elliptical_arc")
                {
                    const int steps = 16;
                    for (int k = 1; k < steps; k++)
                    {
                        double a = c.StartDeg + (c.EndDeg - c.StartDeg) * (k / (double)steps);
                        pts.Add(EvalEllipsePoint2D(c.CenterU, c.CenterV, c.RxMm, c.RyMm, c.RotationDeg, a));
                    }
                }
            }
            return pts;
        }

        private static bool TryParseCurveSegmentList(
            IList<object> curveList,
            IEnumerable<string> known,
            IReadOnlyDictionary<string, double> varsMm,
            out List<EvaluatedSketchCurve2D> rawCurves,
            out string errorReason)
        {
            rawCurves = new List<EvaluatedSketchCurve2D>();
            errorReason = null;
            if (curveList == null || curveList.Count == 0)
            {
                errorReason = "empty curve segment list";
                return false;
            }

            foreach (var item in curveList)
            {
                if (!(item is Dictionary<string, object> cd))
                {
                    errorReason = "invalid curve segment entry";
                    return false;
                }
                string ctype = (JsonCodec.GetString(cd, "type", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                if (ctype == "line")
                {
                    if (!cd.TryGetValue("start", out var sObj) || !cd.TryGetValue("end", out var eObj) ||
                        !TryEvalPt2(sObj, known, varsMm, out double su, out double sv) ||
                        !TryEvalPt2(eObj, known, varsMm, out double eu, out double ev))
                    {
                        errorReason = "failed evaluating line segment endpoints";
                        return false;
                    }
                    if (Math.Sqrt((eu - su) * (eu - su) + (ev - sv) * (ev - sv)) > 1e-4)
                    {
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "line",
                            StartU = su,
                            StartV = sv,
                            EndU = eu,
                            EndV = ev,
                            MidU = 0.5 * (su + eu),
                            MidV = 0.5 * (sv + ev)
                        });
                    }
                }
                else if (ctype == "arc")
                {
                    if (!cd.TryGetValue("start", out var sObj) || !cd.TryGetValue("end", out var eObj) ||
                        !TryEvalPt2(sObj, known, varsMm, out double su, out double sv) ||
                        !TryEvalPt2(eObj, known, varsMm, out double eu, out double ev))
                    {
                        errorReason = "failed evaluating arc endpoints";
                        return false;
                    }
                    double mu, mv, turnDeg = 0.0;
                    bool hasArcGeom = false;
                    if (cd.TryGetValue("turn_deg", out var tObj) && TryEvalRawExpr(tObj, known, varsMm, out turnDeg) && Math.Abs(turnDeg) > 1e-4)
                    {
                        if (!TryComputeArcMidpoint2D(su, sv, eu, ev, turnDeg, out mu, out mv))
                        {
                            errorReason = "degenerate circular arc segment";
                            return false;
                        }
                        hasArcGeom = true;
                    }
                    else if (cd.TryGetValue("mid", out var mObj) && TryEvalPt2(mObj, known, varsMm, out mu, out mv))
                    {
                        hasArcGeom = true;
                    }
                    else
                    {
                        mu = 0.5 * (su + eu);
                        mv = 0.5 * (sv + ev);
                    }

                    if (!hasArcGeom)
                    {
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "line",
                            StartU = su,
                            StartV = sv,
                            EndU = eu,
                            EndV = ev,
                            MidU = mu,
                            MidV = mv
                        });
                        continue;
                    }

                    if (!ValidateArcSegment2D(
                        su, sv, mu, mv, eu, ev,
                        minChordMm: 1e-3, minSagittaMm: 1e-4,
                        out _, out double resolvedSweepDeg, out bool isCollinear, out string arcErr))
                    {
                        errorReason = arcErr ?? "invalid circular arc segment";
                        return false;
                    }

                    if (isCollinear)
                    {
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "line",
                            StartU = su,
                            StartV = sv,
                            EndU = eu,
                            EndV = ev,
                            MidU = 0.5 * (su + eu),
                            MidV = 0.5 * (sv + ev)
                        });
                    }
                    else
                    {
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "arc",
                            StartU = su,
                            StartV = sv,
                            EndU = eu,
                            EndV = ev,
                            MidU = mu,
                            MidV = mv,
                            TurnDeg = Math.Abs(turnDeg) > 1e-4 ? turnDeg : resolvedSweepDeg
                        });
                    }
                }
                else if (ctype == "circle")
                {
                    object cObj = cd.TryGetValue("center", out var c1) ? c1 : (cd.TryGetValue("centre", out var c2) ? c2 : null);
                    if (!TryEvalPt2(cObj, known, varsMm, out double cu, out double cv) ||
                        !cd.TryGetValue("radius", out var rObj) ||
                        !TryEvalRawExpr(rObj, known, varsMm, out double r))
                    {
                        errorReason = "invalid circle center or radius";
                        return false;
                    }
                    var split = SplitCircleToTwoArcs2D(cu, cv, r, minRadiusMm: 0.1);
                    if (split == null)
                    {
                        errorReason = "circle radius is too small or non-finite";
                        return false;
                    }
                    rawCurves.AddRange(split);
                }
                else if (ctype == "elliptical_arc")
                {
                    object cObj = cd.TryGetValue("center", out var c1) ? c1 : (cd.TryGetValue("centre", out var c2) ? c2 : null);
                    if (!TryEvalPt2(cObj, known, varsMm, out double cu, out double cv) ||
                        !cd.TryGetValue("rx", out var rxObj) || !TryEvalRawExpr(rxObj, known, varsMm, out double rx) || rx <= 0.1 ||
                        !cd.TryGetValue("ry", out var ryObj) || !TryEvalRawExpr(ryObj, known, varsMm, out double ry) || ry <= 0.1)
                    {
                        errorReason = "invalid elliptical_arc center or semi-axes";
                        return false;
                    }
                    double rotDeg = 0.0;
                    if (cd.TryGetValue("rotation_deg", out var rotObj))
                        TryEvalRawExpr(rotObj, known, varsMm, out rotDeg);
                    double sDeg = 0.0, eDeg = 360.0;
                    if (cd.TryGetValue("start_deg", out var sdObj))
                        TryEvalRawExpr(sdObj, known, varsMm, out sDeg);
                    if (cd.TryGetValue("end_deg", out var edObj))
                        TryEvalRawExpr(edObj, known, varsMm, out eDeg);
                    double span = eDeg - sDeg;
                    if (Math.Abs(span) < 1e-4)
                    {
                        errorReason = "degenerate elliptical_arc sweep";
                        return false;
                    }
                    if (Math.Abs(span) >= 359.5)
                    {
                        double midDeg = sDeg + span * 0.5;
                        var p0 = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, sDeg);
                        var pm = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, midDeg);
                        var q1 = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, sDeg + span * 0.25);
                        var q3 = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, sDeg + span * 0.75);
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "elliptical_arc",
                            StartU = p0.U, StartV = p0.V, EndU = pm.U, EndV = pm.V, MidU = q1.U, MidV = q1.V,
                            CenterU = cu, CenterV = cv, RxMm = rx, RyMm = ry, RotationDeg = rotDeg, StartDeg = sDeg, EndDeg = midDeg
                        });
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "elliptical_arc",
                            StartU = pm.U, StartV = pm.V, EndU = p0.U, EndV = p0.V, MidU = q3.U, MidV = q3.V,
                            CenterU = cu, CenterV = cv, RxMm = rx, RyMm = ry, RotationDeg = rotDeg, StartDeg = midDeg, EndDeg = eDeg
                        });
                    }
                    else
                    {
                        var ps = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, sDeg);
                        var pe = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, eDeg);
                        var pm = EvalEllipsePoint2D(cu, cv, rx, ry, rotDeg, 0.5 * (sDeg + eDeg));
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "elliptical_arc",
                            StartU = ps.U, StartV = ps.V, EndU = pe.U, EndV = pe.V, MidU = pm.U, MidV = pm.V,
                            CenterU = cu, CenterV = cv, RxMm = rx, RyMm = ry, RotationDeg = rotDeg, StartDeg = sDeg, EndDeg = eDeg
                        });
                    }
                }
                else
                {
                    errorReason = $"unsupported sketch curve type '{ctype}'";
                    return false;
                }
            }

            if (rawCurves.Count < 2)
            {
                errorReason = "curve loop requires at least 2 curve segments";
                return false;
            }
            return true;
        }

        private static bool TryChainSegmentsIntoClosedLoops(
            List<EvaluatedSketchCurve2D> rawCurves,
            out List<List<EvaluatedSketchCurve2D>> loops,
            out string errorReason)
        {
            loops = new List<List<EvaluatedSketchCurve2D>>();
            errorReason = null;
            if (rawCurves == null || rawCurves.Count < 2)
            {
                errorReason = "insufficient curve segments to form a closed loop";
                return false;
            }

            const double exactTol = 1e-3;
            const double snapTol = 0.5;
            var used = new bool[rawCurves.Count];

            for (int startIdx = 0; startIdx < rawCurves.Count; startIdx++)
            {
                if (used[startIdx]) continue;
                used[startIdx] = true;
                var ordered = new List<EvaluatedSketchCurve2D> { rawCurves[startIdx] };
                double headU = rawCurves[startIdx].StartU, headV = rawCurves[startIdx].StartV;
                double tailU = rawCurves[startIdx].EndU, tailV = rawCurves[startIdx].EndV;
                bool closed = false;

                while (true)
                {
                    double closeGap = Math.Sqrt((tailU - headU) * (tailU - headU) + (tailV - headV) * (tailV - headV));
                    if (ordered.Count >= 2 && closeGap <= exactTol)
                    {
                        closed = true;
                        break;
                    }

                    int exactIdx = -1; bool exactRev = false; double exactDist = double.MaxValue;
                    int fuzzyIdx = -1; bool fuzzyRev = false; double fuzzyDist = double.MaxValue;
                    for (int j = 0; j < rawCurves.Count; j++)
                    {
                        if (used[j]) continue;
                        var c = rawCurves[j];
                        double dFwd = Math.Sqrt((c.StartU - tailU) * (c.StartU - tailU) + (c.StartV - tailV) * (c.StartV - tailV));
                        if (dFwd <= exactTol && dFwd < exactDist) { exactDist = dFwd; exactIdx = j; exactRev = false; }
                        if (dFwd <= snapTol && dFwd < fuzzyDist) { fuzzyDist = dFwd; fuzzyIdx = j; fuzzyRev = false; }
                        double dRev = Math.Sqrt((c.EndU - tailU) * (c.EndU - tailU) + (c.EndV - tailV) * (c.EndV - tailV));
                        if (dRev <= exactTol && dRev < exactDist) { exactDist = dRev; exactIdx = j; exactRev = true; }
                        if (dRev <= snapTol && dRev < fuzzyDist) { fuzzyDist = dRev; fuzzyIdx = j; fuzzyRev = true; }
                    }

                    if (exactIdx >= 0)
                    {
                        used[exactIdx] = true;
                        var nextSeg = exactRev ? rawCurves[exactIdx].Reversed() : rawCurves[exactIdx];
                        tailU = nextSeg.EndU;
                        tailV = nextSeg.EndV;
                        ordered.Add(nextSeg);
                        continue;
                    }

                    if (ordered.Count >= 2 && closeGap <= snapTol)
                    {
                        closed = true;
                        break;
                    }

                    if (fuzzyIdx >= 0)
                    {
                        used[fuzzyIdx] = true;
                        var nextSeg = fuzzyRev ? rawCurves[fuzzyIdx].Reversed() : rawCurves[fuzzyIdx];
                        tailU = nextSeg.EndU;
                        tailV = nextSeg.EndV;
                        ordered.Add(nextSeg);
                    }
                    else
                    {
                        break;
                    }
                }

                if (!closed)
                {
                    errorReason = "curve loop is open";
                    return false;
                }
                double area = ComputeExactCurveLoopSignedAreaMm2(ordered);
                if (Math.Abs(area) < 1e-3)
                {
                    errorReason = "degenerate zero-area curve loop";
                    return false;
                }
                loops.Add(ordered);
            }

            return loops.Count > 0;
        }

        private static List<EvaluatedSketchCurve2D> OrientCurveLoop(List<EvaluatedSketchCurve2D> loop, bool wantCcw)
        {
            double area = ComputeExactCurveLoopSignedAreaMm2(loop);
            if ((wantCcw && area < 0.0) || (!wantCcw && area > 0.0))
            {
                var rev = new List<EvaluatedSketchCurve2D>(loop.Count);
                for (int i = loop.Count - 1; i >= 0; i--)
                    rev.Add(loop[i].Reversed());
                return rev;
            }
            return loop;
        }

        internal static bool TryParseExtrusionCurveLoops(
            object curvesObj,
            object voidLoopsObj,
            object holesObj,
            IEnumerable<string> known,
            IReadOnlyDictionary<string, double> varsMm,
            out List<List<EvaluatedSketchCurve2D>> curveLoops,
            out string errorReason)
        {
            curveLoops = null;
            errorReason = null;
            if (!(curvesObj is IList<object> curveList) || curveList.Count == 0)
            {
                errorReason = "missing curves list";
                return false;
            }

            if (!TryParseCurveSegmentList(curveList, known, varsMm, out var rawOuter, out errorReason))
                return false;
            if (!TryChainSegmentsIntoClosedLoops(rawOuter, out var outerCandidates, out errorReason))
                return false;

            // Sort candidate loops from `curves` by descending area so outer loop is first
            outerCandidates.Sort((a, b) =>
                Math.Abs(ComputeExactCurveLoopSignedAreaMm2(b)).CompareTo(Math.Abs(ComputeExactCurveLoopSignedAreaMm2(a))));

            var resultLoops = new List<List<EvaluatedSketchCurve2D>>
            {
                OrientCurveLoop(outerCandidates[0], wantCcw: true)
            };
            for (int i = 1; i < outerCandidates.Count; i++)
                resultLoops.Add(OrientCurveLoop(outerCandidates[i], wantCcw: false));

            if (voidLoopsObj is IList<object> vLoopsList && vLoopsList.Count > 0)
            {
                foreach (var vlObj in vLoopsList)
                {
                    if (!(vlObj is IList<object> vlSegs) || vlSegs.Count == 0)
                    {
                        errorReason = "empty void_loops entry";
                        return false;
                    }
                    if (!TryParseCurveSegmentList(vlSegs, known, varsMm, out var rawVoid, out errorReason))
                        return false;
                    if (!TryChainSegmentsIntoClosedLoops(rawVoid, out var voidChained, out errorReason))
                        return false;
                    foreach (var vc in voidChained)
                        resultLoops.Add(OrientCurveLoop(vc, wantCcw: false));
                }
            }
            else if (resultLoops.Count == 1 && holesObj is IList<object> holesList && holesList.Count > 0)
            {
                foreach (var hObj in holesList)
                {
                    if (hObj is IList<object> hPtsRaw)
                    {
                        var hPts = EvalLoop2D(hPtsRaw, known, varsMm);
                        if (hPts != null && hPts.Count >= 3)
                        {
                            var hCurves = new List<EvaluatedSketchCurve2D>(hPts.Count);
                            for (int i = 0; i < hPts.Count; i++)
                            {
                                var a = hPts[i];
                                var b = hPts[(i + 1) % hPts.Count];
                                if (Math.Sqrt((b.U - a.U) * (b.U - a.U) + (b.V - a.V) * (b.V - a.V)) > 1e-4)
                                {
                                    hCurves.Add(new EvaluatedSketchCurve2D
                                    {
                                        Kind = "line",
                                        StartU = a.U, StartV = a.V, EndU = b.U, EndV = b.V,
                                        MidU = 0.5 * (a.U + b.U), MidV = 0.5 * (a.V + b.V)
                                    });
                                }
                            }
                            if (hCurves.Count >= 3)
                                resultLoops.Add(OrientCurveLoop(hCurves, wantCcw: false));
                        }
                    }
                }
            }

            curveLoops = resultLoops;
            return true;
        }

        private static bool TryEvalRawExpr(object raw, IEnumerable<string> knownNames, IReadOnlyDictionary<string, double> varsMm, out double value)
        {
            value = 0.0;
            if (raw == null) return false;
            try
            {
                if (raw is string s)
                {
                    if (string.IsNullOrWhiteSpace(s)) return false;
                    value = Evaluate(Parse(s.Trim(), knownNames), varsMm);
                    return !double.IsNaN(value) && !double.IsInfinity(value);
                }
                value = Convert.ToDouble(raw, CultureInfo.InvariantCulture);
                return !double.IsNaN(value) && !double.IsInfinity(value);
            }
            catch
            {
                return false;
            }
        }

        private static List<(double U, double V)> EvalLoop2D(IList<object> rawPts, IEnumerable<string> knownNames, IReadOnlyDictionary<string, double> varsMm)
        {
            if (rawPts == null || rawPts.Count < 3) return null;
            var pts = new List<(double U, double V)>(rawPts.Count);
            foreach (var item in rawPts)
            {
                if (!(item is IList<object> pair) || pair.Count < 2)
                    return null;
                if (!TryEvalRawExpr(pair[0], knownNames, varsMm, out double u) ||
                    !TryEvalRawExpr(pair[1], knownNames, varsMm, out double v))
                    return null;
                pts.Add((u, v));
            }
            return pts.Count >= 3 ? pts : null;
        }

        internal static bool TryEvaluatePolygonExtrusion(
            Dictionary<string, object> fd,
            IReadOnlyDictionary<string, double> varsMm,
            out EvaluatedPolygonExtrusion result)
        {
            result = null;
            if (fd == null) return false;
            if (!fd.TryGetValue("from", out var fromObj) || !fd.TryGetValue("to", out var toObj))
                return false;

            var known = varsMm != null ? varsMm.Keys.ToList() : new List<string>();
            if (!TryEvalRawExpr(fromObj, known, varsMm, out double fromMm) ||
                !TryEvalRawExpr(toObj, known, varsMm, out double toMm))
                return false;
            if (Math.Abs(toMm - fromMm) < 0.1)
                return false;

            double w0 = Math.Min(fromMm, toMm);
            double w1 = Math.Max(fromMm, toMm);
            string plane = (JsonCodec.GetString(fd, "plane", "xy") ?? "xy").Trim().ToLowerInvariant();
            if (plane != "xy" && plane != "xz" && plane != "yz")
                return false;

            fd.TryGetValue("curves", out var curvesObj);
            fd.TryGetValue("void_loops", out var voidLoopsObj);
            fd.TryGetValue("holes", out var holesObj);
            List<List<EvaluatedSketchCurve2D>> parsedCurveLoops = null;
            bool hasCurveLoops = curvesObj != null &&
                TryParseExtrusionCurveLoops(curvesObj, voidLoopsObj, holesObj, known, varsMm, out parsedCurveLoops, out _);

            List<List<(double U, double V)>> loops = new List<List<(double U, double V)>>();
            if (fd.TryGetValue("profile", out var profObj) && profObj is IList<object> profList && profList.Count >= 3)
            {
                var outer = EvalLoop2D(profList, known, varsMm);
                if (outer != null)
                {
                    loops.Add(outer);
                    if (holesObj is IList<object> holesList)
                    {
                        foreach (var hObj in holesList)
                        {
                            if (hObj is IList<object> hList)
                            {
                                var hLoop = EvalLoop2D(hList, known, varsMm);
                                if (hLoop != null)
                                    loops.Add(hLoop);
                            }
                        }
                    }
                }
            }

            if (!hasCurveLoops && loops.Count == 0)
                return false;

            if (hasCurveLoops && loops.Count == 0)
            {
                foreach (var cl in parsedCurveLoops)
                    loops.Add(SampleEvaluatedLoopDense2D(cl));
            }

            double minX = double.MaxValue, maxX = double.MinValue;
            double minY = double.MaxValue, maxY = double.MinValue;
            double minZ = double.MaxValue, maxZ = double.MinValue;
            var bboxPts = hasCurveLoops ? SampleEvaluatedLoopDense2D(parsedCurveLoops[0]) : loops[0];
            foreach (var pt in bboxPts)
            {
                foreach (double w in new[] { w0, w1 })
                {
                    var (x, y, z) = MapPlaneUvw(plane, pt.U, pt.V, w);
                    if (x < minX) minX = x;
                    if (x > maxX) maxX = x;
                    if (y < minY) minY = y;
                    if (y > maxY) maxY = y;
                    if (z < minZ) minZ = z;
                    if (z > maxZ) maxZ = z;
                }
            }

            result = new EvaluatedPolygonExtrusion
            {
                Plane = plane,
                LoopsMm = loops,
                CurveLoops = hasCurveLoops ? parsedCurveLoops : null,
                FromMm = w0,
                ToMm = w1,
                MinXMm = minX,
                MaxXMm = maxX,
                MinYMm = minY,
                MaxYMm = maxY,
                MinZMm = minZ,
                MaxZMm = maxZ
            };
            return true;
        }
    }
}
