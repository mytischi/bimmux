using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Text;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed blend, revolve, sweep, and explicit bounding-box evaluation helpers.
    /// </summary>
    internal static partial class ParametricFormulaEngine
    {
        internal sealed class EvaluatedSketchCurve2D
        {
            public string Kind { get; set; } = "line"; // "line" | "arc" | "elliptical_arc"
            public double StartU { get; set; }
            public double StartV { get; set; }
            public double EndU { get; set; }
            public double EndV { get; set; }
            public double MidU { get; set; }
            public double MidV { get; set; }
            public double TurnDeg { get; set; }
            public double CenterU { get; set; }
            public double CenterV { get; set; }
            public double RxMm { get; set; }
            public double RyMm { get; set; }
            public double RotationDeg { get; set; }
            public double StartDeg { get; set; }
            public double EndDeg { get; set; }

            public EvaluatedSketchCurve2D Reversed()
            {
                if (Kind == "arc")
                {
                    return new EvaluatedSketchCurve2D
                    {
                        Kind = "arc",
                        StartU = EndU,
                        StartV = EndV,
                        EndU = StartU,
                        EndV = StartV,
                        MidU = MidU,
                        MidV = MidV,
                        TurnDeg = -TurnDeg
                    };
                }
                if (Kind == "elliptical_arc")
                {
                    return new EvaluatedSketchCurve2D
                    {
                        Kind = "elliptical_arc",
                        StartU = EndU,
                        StartV = EndV,
                        EndU = StartU,
                        EndV = StartV,
                        MidU = MidU,
                        MidV = MidV,
                        CenterU = CenterU,
                        CenterV = CenterV,
                        RxMm = RxMm,
                        RyMm = RyMm,
                        RotationDeg = RotationDeg,
                        StartDeg = EndDeg,
                        EndDeg = StartDeg
                    };
                }
                return new EvaluatedSketchCurve2D
                {
                    Kind = "line",
                    StartU = EndU,
                    StartV = EndV,
                    EndU = StartU,
                    EndV = StartV,
                    MidU = MidU,
                    MidV = MidV
                };
            }
        }

        internal sealed class EvaluatedBlend
        {
            public string Plane { get; set; } = "xy";
            public List<EvaluatedSketchCurve2D> BottomCurves { get; set; } = new List<EvaluatedSketchCurve2D>();
            public List<EvaluatedSketchCurve2D> TopCurves { get; set; } = new List<EvaluatedSketchCurve2D>();
            public double BottomMm { get; set; }
            public double TopMm { get; set; }
            public double MinXMm { get; set; }
            public double MaxXMm { get; set; }
            public double MinYMm { get; set; }
            public double MaxYMm { get; set; }
            public double MinZMm { get; set; }
            public double MaxZMm { get; set; }
        }

        internal sealed class BlendPlaneSpecFt
        {
            public double BottomWMm { get; set; }
            public double TopWMm { get; set; }
            public double OriginXFt { get; set; }
            public double OriginYFt { get; set; }
            public double OriginZFt { get; set; }
            public double SeparationFt { get; set; }
        }

        /// <summary>
        /// Computes strictly distinct bottom (sketchPlane) and top plane coordinates in feet for
        /// <c>FamilyCreate.NewBlend</c>. Placing topProfile at <see cref="BlendPlaneSpecFt.TopWMm"/>
        /// prevents Revit 2024's "Unexpected internal error: code 1" when both profiles share an elevation.
        /// </summary>
        internal static BlendPlaneSpecFt ComputeBlendPlaneSpecFt(string plane, double bottomMm, double topMm, double sillMm)
        {
            const double mmToFt = 1.0 / 304.8;
            string p = (plane ?? "xy").Trim().ToLowerInvariant();
            double bW = Math.Min(bottomMm, topMm);
            double tW = Math.Max(bottomMm, topMm);
            if (p == "xy")
            {
                bW += sillMm;
                tW += sillMm;
            }
            var (ox, oy, oz) = MapPlaneUvw(p, 0.0, 0.0, bW);
            return new BlendPlaneSpecFt
            {
                BottomWMm = bW,
                TopWMm = tW,
                OriginXFt = ox * mmToFt,
                OriginYFt = oy * mmToFt,
                OriginZFt = oz * mmToFt,
                SeparationFt = (tW - bW) * mmToFt
            };
        }

        internal static (double U, double V) EvalEllipsePoint2D(double cu, double cv, double rx, double ry, double rotDeg, double angDeg)
        {
            double rot = rotDeg * Math.PI / 180.0;
            double ang = angDeg * Math.PI / 180.0;
            double lx = rx * Math.Cos(ang);
            double ly = ry * Math.Sin(ang);
            double cr = Math.Cos(rot);
            double sr = Math.Sin(rot);
            return (cu + lx * cr - ly * sr, cv + lx * sr + ly * cr);
        }

        internal static bool TryComputeArcMidpoint2D(
            double su, double sv, double eu, double ev, double turnDeg,
            out double mu, out double mv)
        {
            mu = 0.5 * (su + eu);
            mv = 0.5 * (sv + ev);
            double dx = eu - su;
            double dy = ev - sv;
            double chord = Math.Sqrt(dx * dx + dy * dy);
            if (chord < 1e-6 || Math.Abs(turnDeg) < 1e-4 || Math.Abs(turnDeg) >= 359.999)
                return false;
            double theta = turnDeg * Math.PI / 180.0;
            double half = theta * 0.5;
            double lx = -dy / chord;
            double ly = dx / chord;
            double dLeft = Math.Abs(Math.Abs(half) - Math.PI * 0.5) < 1e-9
                ? 0.0
                : (chord * 0.5) / Math.Tan(half);
            double cx = 0.5 * (su + eu) + lx * dLeft;
            double cy = 0.5 * (sv + ev) + ly * dLeft;
            double r = Math.Sqrt((su - cx) * (su - cx) + (sv - cy) * (sv - cy));
            double a0 = Math.Atan2(sv - cy, su - cx);
            double amid = a0 + half;
            mu = cx + r * Math.Cos(amid);
            mv = cy + r * Math.Sin(amid);
            return true;
        }

        private static bool TryEvalPt2(object raw, IEnumerable<string> known, IReadOnlyDictionary<string, double> varsMm, out double u, out double v)
        {
            u = 0.0;
            v = 0.0;
            if (!(raw is IList<object> arr) || arr.Count < 2)
                return false;
            return TryEvalRawExpr(arr[0], known, varsMm, out u) &&
                   TryEvalRawExpr(arr[1], known, varsMm, out v);
        }

        private static List<(double U, double V)> SampleEvaluatedLoop2D(List<EvaluatedSketchCurve2D> loop)
        {
            var pts = new List<(double U, double V)>();
            foreach (var c in loop)
            {
                pts.Add((c.StartU, c.StartV));
                if (c.Kind == "arc")
                {
                    pts.Add((c.MidU, c.MidV));
                }
                else if (c.Kind == "elliptical_arc")
                {
                    const int steps = 8;
                    for (int k = 1; k < steps; k++)
                    {
                        double a = c.StartDeg + (c.EndDeg - c.StartDeg) * (k / (double)steps);
                        pts.Add(EvalEllipsePoint2D(c.CenterU, c.CenterV, c.RxMm, c.RyMm, c.RotationDeg, a));
                    }
                }
            }
            return pts;
        }

        private static double SignedArea2D(List<(double U, double V)> pts)
        {
            double a2 = 0.0;
            for (int i = 0; i < pts.Count; i++)
            {
                var p0 = pts[i];
                var p1 = pts[(i + 1) % pts.Count];
                a2 += p0.U * p1.V - p1.U * p0.V;
            }
            return 0.5 * a2;
        }

        private static bool TryParseAndNormalizeBlendLoop(
            object curvesObj,
            object profileObj,
            IEnumerable<string> known,
            IReadOnlyDictionary<string, double> varsMm,
            out List<EvaluatedSketchCurve2D> normalizedLoop,
            out string errorReason)
        {
            normalizedLoop = null;
            errorReason = null;
            var rawCurves = new List<EvaluatedSketchCurve2D>();

            if (curvesObj is IList<object> curveList && curveList.Count > 0)
            {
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
                        if (cd.TryGetValue("turn_deg", out var tObj) && TryEvalRawExpr(tObj, known, varsMm, out turnDeg) && Math.Abs(turnDeg) > 1e-4)
                        {
                            if (!TryComputeArcMidpoint2D(su, sv, eu, ev, turnDeg, out mu, out mv))
                            {
                                errorReason = "degenerate circular arc segment";
                                return false;
                            }
                        }
                        else if (cd.TryGetValue("mid", out var mObj) && TryEvalPt2(mObj, known, varsMm, out mu, out mv))
                        {
                            if (!ValidateArcSegment2D(
                                su, sv, mu, mv, eu, ev,
                                minChordMm: 1e-3, minSagittaMm: 1e-4,
                                out _, out double resolvedSweep, out bool isCollinear, out string arcErr))
                            {
                                errorReason = arcErr ?? "degenerate circular arc segment";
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
                                continue;
                            }
                            turnDeg = resolvedSweep;
                        }
                        else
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
                            continue;
                        }
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "arc",
                            StartU = su,
                            StartV = sv,
                            EndU = eu,
                            EndV = ev,
                            MidU = mu,
                            MidV = mv,
                            TurnDeg = turnDeg
                        });
                    }
                    else if (ctype == "circle")
                    {
                        object cObj = cd.TryGetValue("center", out var c1) ? c1 : (cd.TryGetValue("centre", out var c2) ? c2 : null);
                        if (!TryEvalPt2(cObj, known, varsMm, out double cu, out double cv) ||
                            !cd.TryGetValue("radius", out var rObj) ||
                            !TryEvalRawExpr(rObj, known, varsMm, out double r) || r <= 0.1)
                        {
                            errorReason = "invalid circle center or radius";
                            return false;
                        }
                        // Revit FamilyCreate.NewBlend requires >= 2 curve segments per loop: split circle into 2 180-deg arcs.
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "arc",
                            StartU = cu + r,
                            StartV = cv,
                            EndU = cu - r,
                            EndV = cv,
                            MidU = cu,
                            MidV = cv + r,
                            TurnDeg = 180.0
                        });
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "arc",
                            StartU = cu - r,
                            StartV = cv,
                            EndU = cu + r,
                            EndV = cv,
                            MidU = cu,
                            MidV = cv - r,
                            TurnDeg = 180.0
                        });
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
                        // Split full/near-full 360-deg ellipse into two 180-deg halves (NewBlend requires >= 2 segments).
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
                                StartU = p0.U,
                                StartV = p0.V,
                                EndU = pm.U,
                                EndV = pm.V,
                                MidU = q1.U,
                                MidV = q1.V,
                                CenterU = cu,
                                CenterV = cv,
                                RxMm = rx,
                                RyMm = ry,
                                RotationDeg = rotDeg,
                                StartDeg = sDeg,
                                EndDeg = midDeg
                            });
                            rawCurves.Add(new EvaluatedSketchCurve2D
                            {
                                Kind = "elliptical_arc",
                                StartU = pm.U,
                                StartV = pm.V,
                                EndU = p0.U,
                                EndV = p0.V,
                                MidU = q3.U,
                                MidV = q3.V,
                                CenterU = cu,
                                CenterV = cv,
                                RxMm = rx,
                                RyMm = ry,
                                RotationDeg = rotDeg,
                                StartDeg = midDeg,
                                EndDeg = eDeg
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
                                StartU = ps.U,
                                StartV = ps.V,
                                EndU = pe.U,
                                EndV = pe.V,
                                MidU = pm.U,
                                MidV = pm.V,
                                CenterU = cu,
                                CenterV = cv,
                                RxMm = rx,
                                RyMm = ry,
                                RotationDeg = rotDeg,
                                StartDeg = sDeg,
                                EndDeg = eDeg
                            });
                        }
                    }
                    else
                    {
                        errorReason = $"unsupported blend curve type '{ctype}'";
                        return false;
                    }
                }
            }
            else if (profileObj is IList<object> profList && profList.Count >= 3)
            {
                var pts = EvalLoop2D(profList, known, varsMm);
                if (pts == null || pts.Count < 3)
                {
                    errorReason = "invalid blend polygon profile";
                    return false;
                }
                for (int i = 0; i < pts.Count; i++)
                {
                    var a = pts[i];
                    var b = pts[(i + 1) % pts.Count];
                    if (Math.Sqrt((b.U - a.U) * (b.U - a.U) + (b.V - a.V) * (b.V - a.V)) > 1e-4)
                    {
                        rawCurves.Add(new EvaluatedSketchCurve2D
                        {
                            Kind = "line",
                            StartU = a.U,
                            StartV = a.V,
                            EndU = b.U,
                            EndV = b.V,
                            MidU = 0.5 * (a.U + b.U),
                            MidV = 0.5 * (a.V + b.V)
                        });
                    }
                }
            }
            else
            {
                errorReason = "missing blend contour curves/profile";
                return false;
            }

            if (rawCurves.Count < 2)
            {
                errorReason = "blend contour requires at least 2 curve segments";
                return false;
            }

            // Chain segments end-to-end into one closed loop
            const double snapTol = 0.5;
            var used = new bool[rawCurves.Count];
            used[0] = true;
            var ordered = new List<EvaluatedSketchCurve2D>(rawCurves.Count) { rawCurves[0] };
            double headU = rawCurves[0].StartU, headV = rawCurves[0].StartV;
            double tailU = rawCurves[0].EndU, tailV = rawCurves[0].EndV;

            while (ordered.Count < rawCurves.Count)
            {
                int bestIdx = -1;
                bool bestRev = false;
                double bestDist = double.MaxValue;
                for (int j = 0; j < rawCurves.Count; j++)
                {
                    if (used[j]) continue;
                    var c = rawCurves[j];
                    double dFwd = Math.Sqrt((c.StartU - tailU) * (c.StartU - tailU) + (c.StartV - tailV) * (c.StartV - tailV));
                    if (dFwd <= snapTol && dFwd < bestDist)
                    {
                        bestDist = dFwd;
                        bestIdx = j;
                        bestRev = false;
                    }
                    double dRev = Math.Sqrt((c.EndU - tailU) * (c.EndU - tailU) + (c.EndV - tailV) * (c.EndV - tailV));
                    if (dRev <= snapTol && dRev < bestDist)
                    {
                        bestDist = dRev;
                        bestIdx = j;
                        bestRev = true;
                    }
                }
                if (bestIdx < 0)
                {
                    errorReason = "blend contour segments do not form a single closed loop";
                    return false;
                }
                used[bestIdx] = true;
                var nextSeg = bestRev ? rawCurves[bestIdx].Reversed() : rawCurves[bestIdx];
                tailU = nextSeg.EndU;
                tailV = nextSeg.EndV;
                ordered.Add(nextSeg);
            }

            double closeGap = Math.Sqrt((tailU - headU) * (tailU - headU) + (tailV - headV) * (tailV - headV));
            if (closeGap > snapTol)
            {
                errorReason = $"blend contour loop is open (gap {closeGap:F2} mm)";
                return false;
            }

            // Enforce CCW orientation in sketch plane (u, v)
            var sampled = SampleEvaluatedLoop2D(ordered);
            double area = SignedArea2D(sampled);
            if (Math.Abs(area) < 1e-3)
            {
                errorReason = "degenerate zero-area blend contour";
                return false;
            }
            if (area < 0.0)
            {
                ordered.Reverse();
                for (int i = 0; i < ordered.Count; i++)
                    ordered[i] = ordered[i].Reversed();
            }

            normalizedLoop = ordered;
            return true;
        }

        internal static bool TryEvaluateBlend(
            Dictionary<string, object> fd,
            IReadOnlyDictionary<string, double> varsMm,
            out EvaluatedBlend result,
            out string errorReason)
        {
            result = null;
            errorReason = null;
            if (fd == null)
            {
                errorReason = "null blend form";
                return false;
            }
            if (!fd.TryGetValue("from", out var fromObj) || !fd.TryGetValue("to", out var toObj))
            {
                errorReason = "blend is missing 'from' or 'to' elevation offset";
                return false;
            }
            var known = varsMm != null ? varsMm.Keys.ToList() : new List<string>();
            if (!TryEvalRawExpr(fromObj, known, varsMm, out double fromMm) ||
                !TryEvalRawExpr(toObj, known, varsMm, out double toMm))
            {
                errorReason = "failed evaluating blend 'from'/'to' expressions";
                return false;
            }
            if (Math.Abs(toMm - fromMm) < 0.1)
            {
                errorReason = $"blend top and bottom elevations coincide (from={fromMm:F2}mm, to={toMm:F2}mm)";
                return false;
            }

            string plane = (JsonCodec.GetString(fd, "plane", "xy") ?? "xy").Trim().ToLowerInvariant();
            if (plane != "xy" && plane != "xz" && plane != "yz")
            {
                errorReason = $"unsupported blend sketch plane '{plane}'";
                return false;
            }

            fd.TryGetValue("bottom_curves", out var botCurvesObj);
            fd.TryGetValue("bottom_profile", out var botProfObj);
            fd.TryGetValue("top_curves", out var topCurvesObj);
            fd.TryGetValue("top_profile", out var topProfObj);

            if (!TryParseAndNormalizeBlendLoop(botCurvesObj, botProfObj, known, varsMm, out var botLoop, out string botErr))
            {
                errorReason = "bottom contour: " + botErr;
                return false;
            }
            if (!TryParseAndNormalizeBlendLoop(topCurvesObj, topProfObj, known, varsMm, out var topLoop, out string topErr))
            {
                errorReason = "top contour: " + topErr;
                return false;
            }

            double w0 = fromMm;
            double w1 = toMm;
            if (w0 > w1)
            {
                var tmp = botLoop;
                botLoop = topLoop;
                topLoop = tmp;
                w0 = toMm;
                w1 = fromMm;
            }

            // Align starting segment of topLoop to bottomLoop to prevent twisting in Revit's default vertex map
            if (topLoop.Count > 1)
            {
                int bestShift = 0;
                double bestCost = double.MaxValue;
                if (botLoop.Count == topLoop.Count)
                {
                    int kLen = botLoop.Count;
                    for (int shift = 0; shift < kLen; shift++)
                    {
                        double cost = 0.0;
                        for (int k = 0; k < kLen; k++)
                        {
                            var bc = botLoop[k];
                            var tc = topLoop[(k + shift) % kLen];
                            cost += (bc.StartU - tc.StartU) * (bc.StartU - tc.StartU) +
                                    (bc.StartV - tc.StartV) * (bc.StartV - tc.StartV) +
                                    (bc.MidU - tc.MidU) * (bc.MidU - tc.MidU) +
                                    (bc.MidV - tc.MidV) * (bc.MidV - tc.MidV);
                        }
                        if (cost < bestCost)
                        {
                            bestCost = cost;
                            bestShift = shift;
                        }
                    }
                }
                else
                {
                    var b0 = botLoop[0];
                    for (int shift = 0; shift < topLoop.Count; shift++)
                    {
                        var t0 = topLoop[shift];
                        double d = (b0.StartU - t0.StartU) * (b0.StartU - t0.StartU) +
                                   (b0.StartV - t0.StartV) * (b0.StartV - t0.StartV);
                        if (d < bestCost)
                        {
                            bestCost = d;
                            bestShift = shift;
                        }
                    }
                }
                if (bestShift > 0)
                {
                    var rotated = new List<EvaluatedSketchCurve2D>(topLoop.Count);
                    for (int i = 0; i < topLoop.Count; i++)
                        rotated.Add(topLoop[(i + bestShift) % topLoop.Count]);
                    topLoop = rotated;
                }
            }

            double minX = double.MaxValue, maxX = double.MinValue;
            double minY = double.MaxValue, maxY = double.MinValue;
            double minZ = double.MaxValue, maxZ = double.MinValue;
            void IncludeLoop(List<EvaluatedSketchCurve2D> lp, double w)
            {
                foreach (var pt in SampleEvaluatedLoop2D(lp))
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
            IncludeLoop(botLoop, w0);
            IncludeLoop(topLoop, w1);

            result = new EvaluatedBlend
            {
                Plane = plane,
                BottomCurves = botLoop,
                TopCurves = topLoop,
                BottomMm = w0,
                TopMm = w1,
                MinXMm = minX,
                MaxXMm = maxX,
                MinYMm = minY,
                MaxYMm = maxY,
                MinZMm = minZ,
                MaxZMm = maxZ
            };
            return true;
        }

        internal static bool TryEvaluateRevolveBoundsMm(
            Dictionary<string, object> fd,
            IReadOnlyDictionary<string, double> varsMm,
            out double minXMm, out double maxXMm,
            out double minYMm, out double maxYMm,
            out double minZMm, out double maxZMm)
        {
            minXMm = maxXMm = minYMm = maxYMm = minZMm = maxZMm = 0.0;
            if (fd == null)
                return false;

            var known = varsMm != null ? varsMm.Keys.ToList() : new List<string>();
            if (fd.TryGetValue("profile", out var profObj) && profObj is IList<object> profList && profList.Count >= 2)
            {
                var pts = new List<(double U, double V)>(profList.Count);
                foreach (var item in profList)
                {
                    if (!(item is IList<object> pair) || pair.Count < 2)
                        return false;
                    if (!TryEvalRawExpr(pair[0], known, varsMm, out double u) ||
                        !TryEvalRawExpr(pair[1], known, varsMm, out double v))
                        return false;
                    pts.Add((u, v));
                }

                string plane = (JsonCodec.GetString(fd, "plane", "xz") ?? "xz").Trim().ToLowerInvariant();
                double axisU = fd.TryGetValue("axis_u", out var auObj) && TryEvalRawExpr(auObj, known, varsMm, out double au) ? au : 0.0;
                double defaultAxisX = plane == "yz" ? 0.0 : axisU;
                double defaultAxisY = plane == "yz" ? axisU : 0.0;
                double axisX = fd.TryGetValue("axis_x", out var axObj) && TryEvalRawExpr(axObj, known, varsMm, out double ax) ? ax : defaultAxisX;
                double axisY = fd.TryGetValue("axis_y", out var ayObj) && TryEvalRawExpr(ayObj, known, varsMm, out double ay) ? ay : defaultAxisY;
                double axisZ = fd.TryGetValue("axis_z", out var azObj) && TryEvalRawExpr(azObj, known, varsMm, out double az) ? az : 0.0;
                double startDeg = fd.TryGetValue("start_deg", out var sdObj) && TryEvalRawExpr(sdObj, known, varsMm, out double sd) ? sd : 0.0;
                double endDeg = fd.TryGetValue("end_deg", out var edObj) && TryEvalRawExpr(edObj, known, varsMm, out double ed) ? ed : 360.0;

                double maxR = 0.0;
                double minV = double.MaxValue, maxV = double.MinValue;
                foreach (var (u, v) in pts)
                {
                    double r = Math.Abs(u - axisU);
                    if (r > maxR) maxR = r;
                    if (v < minV) minV = v;
                    if (v > maxV) maxV = v;
                }
                if (minV > maxV)
                    return false;

                double sweepDeg = Math.Abs(endDeg - startDeg);
                if (sweepDeg <= 1e-6)
                    return false;
                double radMinCos = -1.0, radMaxCos = 1.0, radMinSin = -1.0, radMaxSin = 1.0;
                if (sweepDeg > 1e-6 && sweepDeg < 360.0 - 1e-6)
                {
                    double a0 = Math.Min(startDeg, endDeg);
                    double a1 = Math.Max(startDeg, endDeg);
                    radMinCos = double.MaxValue; radMaxCos = double.MinValue;
                    radMinSin = double.MaxValue; radMaxSin = double.MinValue;
                    var sampleAngles = new List<double> { a0, a1 };
                    double firstQuarter = Math.Ceiling(a0 / 90.0) * 90.0;
                    for (double q = firstQuarter; q < a1; q += 90.0)
                        sampleAngles.Add(q);
                    foreach (double deg in sampleAngles)
                    {
                        double rad = deg * Math.PI / 180.0;
                        double c = Math.Cos(rad), s = Math.Sin(rad);
                        if (c < radMinCos) radMinCos = c;
                        if (c > radMaxCos) radMaxCos = c;
                        if (s < radMinSin) radMinSin = s;
                        if (s > radMaxSin) radMaxSin = s;
                    }
                    // Include radial points down to minR (0 if profile touches axis)
                    double minR = pts.Min(p => Math.Abs(p.U - axisU));
                    double c0 = Math.Min(minR * radMinCos, maxR * radMinCos);
                    double c1 = Math.Max(minR * radMaxCos, maxR * radMaxCos);
                    double s0 = Math.Min(minR * radMinSin, maxR * radMinSin);
                    double s1 = Math.Max(minR * radMaxSin, maxR * radMaxSin);
                    if (plane == "xy")
                    {
                        minXMm = axisX + c0; maxXMm = axisX + c1;
                        minYMm = minV; maxYMm = maxV;
                        minZMm = axisZ + s0; maxZMm = axisZ + s1;
                    }
                    else
                    {
                        minXMm = axisX + c0; maxXMm = axisX + c1;
                        minYMm = axisY + s0; maxYMm = axisY + s1;
                        minZMm = minV; maxZMm = maxV;
                    }
                    return true;
                }

                if (plane == "xy")
                {
                    minXMm = axisX - maxR; maxXMm = axisX + maxR;
                    minYMm = minV; maxYMm = maxV;
                    minZMm = axisZ - maxR; maxZMm = axisZ + maxR;
                }
                else
                {
                    minXMm = axisX - maxR; maxXMm = axisX + maxR;
                    minYMm = axisY - maxR; maxYMm = axisY + maxR;
                    minZMm = minV; maxZMm = maxV;
                }
                return true;
            }

            return TryEvaluateExplicitBoundsMm(fd, known, varsMm, out minXMm, out maxXMm, out minYMm, out maxYMm, out minZMm, out maxZMm);
        }

        internal static bool TryEvaluateSweepBoundsMm(
            Dictionary<string, object> fd,
            IReadOnlyDictionary<string, double> varsMm,
            out double minXMm, out double maxXMm,
            out double minYMm, out double maxYMm,
            out double minZMm, out double maxZMm)
        {
            minXMm = maxXMm = minYMm = maxYMm = minZMm = maxZMm = 0.0;
            if (fd == null)
                return false;

            // Swept-blend shorthand with bottom/top profiles + from/to behaves like blend bounds
            if (!fd.ContainsKey("path") &&
                (fd.ContainsKey("bottom_curves") || fd.ContainsKey("bottom_profile")) &&
                (fd.ContainsKey("top_curves") || fd.ContainsKey("top_profile")) &&
                TryEvaluateBlend(fd, varsMm, out var eb, out _))
            {
                minXMm = eb.MinXMm; maxXMm = eb.MaxXMm;
                minYMm = eb.MinYMm; maxYMm = eb.MaxYMm;
                minZMm = eb.MinZMm; maxZMm = eb.MaxZMm;
                return true;
            }

            var known = varsMm != null ? varsMm.Keys.ToList() : new List<string>();
            if (fd.TryGetValue("path", out var pathObj) && pathObj is IList<object> pathList && pathList.Count >= 2)
            {
                double pMinX = double.MaxValue, pMaxX = double.MinValue;
                double pMinY = double.MaxValue, pMaxY = double.MinValue;
                double pMinZ = double.MaxValue, pMaxZ = double.MinValue;
                foreach (var item in pathList)
                {
                    if (!(item is IList<object> pt) || pt.Count < 3)
                        return false;
                    if (!TryEvalRawExpr(pt[0], known, varsMm, out double x) ||
                        !TryEvalRawExpr(pt[1], known, varsMm, out double y) ||
                        !TryEvalRawExpr(pt[2], known, varsMm, out double z))
                        return false;
                    if (x < pMinX) pMinX = x; if (x > pMaxX) pMaxX = x;
                    if (y < pMinY) pMinY = y; if (y > pMaxY) pMaxY = y;
                    if (z < pMinZ) pMinZ = z; if (z > pMaxZ) pMaxZ = z;
                }

                double minU = 0.0, maxU = 0.0, minV = 0.0, maxV = 0.0, maxRadius = 0.0;
                bool hasProfile = false;
                void AccumulateProfile(string key)
                {
                    if (!fd.TryGetValue(key, out var po) || !(po is IList<object> pl))
                        return;
                    foreach (var pItem in pl)
                    {
                        if (!(pItem is IList<object> pair) || pair.Count < 2)
                            continue;
                        if (!TryEvalRawExpr(pair[0], known, varsMm, out double u) ||
                            !TryEvalRawExpr(pair[1], known, varsMm, out double v))
                            continue;
                        if (!hasProfile)
                        {
                            minU = maxU = u;
                            minV = maxV = v;
                            hasProfile = true;
                        }
                        else
                        {
                            if (u < minU) minU = u; if (u > maxU) maxU = u;
                            if (v < minV) minV = v; if (v > maxV) maxV = v;
                        }
                        double r = Math.Sqrt(u * u + v * v);
                        if (r > maxRadius) maxRadius = r;
                    }
                }
                AccumulateProfile("profile");
                AccumulateProfile("bottom_profile");
                AccumulateProfile("top_profile");
                AccumulateProfile("profile1");
                AccumulateProfile("profile2");

                if (!hasProfile && fd.TryGetValue("radius", out var rObj) && TryEvalRawExpr(rObj, known, varsMm, out double rad) && rad > 0.0)
                {
                    minU = -rad; maxU = rad;
                    minV = -rad; maxV = rad;
                    maxRadius = rad;
                    hasProfile = true;
                }

                double maxAbsU = Math.Max(Math.Abs(minU), Math.Abs(maxU));
                double dx = pMaxX - pMinX;
                double dy = pMaxY - pMinY;
                double dz = pMaxZ - pMinZ;

                if (dy < 1e-6 && dz < 1e-6)
                {
                    minXMm = pMinX; maxXMm = pMaxX;
                    minYMm = pMinY + minU; maxYMm = pMaxY + maxU;
                    minZMm = pMinZ + minV; maxZMm = pMaxZ + maxV;
                }
                else if (dx < 1e-6 && dz < 1e-6)
                {
                    minXMm = pMinX + minU; maxXMm = pMaxX + maxU;
                    minYMm = pMinY; maxYMm = pMaxY;
                    minZMm = pMinZ + minV; maxZMm = pMaxZ + maxV;
                }
                else if (dx < 1e-6 && dy < 1e-6)
                {
                    minXMm = pMinX + minU; maxXMm = pMaxX + maxU;
                    minYMm = pMinY + minV; maxYMm = pMaxY + maxV;
                    minZMm = pMinZ; maxZMm = pMaxZ;
                }
                else if (dz < 1e-6)
                {
                    minXMm = pMinX - maxAbsU; maxXMm = pMaxX + maxAbsU;
                    minYMm = pMinY - maxAbsU; maxYMm = pMaxY + maxAbsU;
                    minZMm = pMinZ + minV; maxZMm = pMaxZ + maxV;
                }
                else if (dy < 1e-6)
                {
                    minXMm = pMinX - maxAbsU; maxXMm = pMaxX + maxAbsU;
                    minYMm = pMinY + minV; maxYMm = pMaxY + maxV;
                    minZMm = pMinZ - maxAbsU; maxZMm = pMaxZ + maxAbsU;
                }
                else if (dx < 1e-6)
                {
                    minXMm = pMinX + minV; maxXMm = pMaxX + maxV;
                    minYMm = pMinY - maxAbsU; maxYMm = pMaxY + maxAbsU;
                    minZMm = pMinZ - maxAbsU; maxZMm = pMaxZ + maxAbsU;
                }
                else
                {
                    minXMm = pMinX - maxRadius; maxXMm = pMaxX + maxRadius;
                    minYMm = pMinY - maxRadius; maxYMm = pMaxY + maxRadius;
                    minZMm = pMinZ - maxRadius; maxZMm = pMaxZ + maxRadius;
                }
                return true;
            }

            return TryEvaluateExplicitBoundsMm(fd, known, varsMm, out minXMm, out maxXMm, out minYMm, out maxYMm, out minZMm, out maxZMm);
        }

        private static bool TryEvaluateExplicitBoundsMm(
            Dictionary<string, object> fd,
            IEnumerable<string> known,
            IReadOnlyDictionary<string, double> varsMm,
            out double minXMm, out double maxXMm,
            out double minYMm, out double maxYMm,
            out double minZMm, out double maxZMm)
        {
            minXMm = maxXMm = minYMm = maxYMm = minZMm = maxZMm = 0.0;
            if (fd == null ||
                !fd.TryGetValue("x0", out var x0o) || !fd.TryGetValue("x1", out var x1o) ||
                !fd.TryGetValue("y0", out var y0o) || !fd.TryGetValue("y1", out var y1o) ||
                !fd.TryGetValue("z0", out var z0o) || !fd.TryGetValue("z1", out var z1o))
                return false;

            if (!TryEvalRawExpr(x0o, known, varsMm, out double x0) ||
                !TryEvalRawExpr(x1o, known, varsMm, out double x1) ||
                !TryEvalRawExpr(y0o, known, varsMm, out double y0) ||
                !TryEvalRawExpr(y1o, known, varsMm, out double y1) ||
                !TryEvalRawExpr(z0o, known, varsMm, out double z0) ||
                !TryEvalRawExpr(z1o, known, varsMm, out double z1))
                return false;

            minXMm = Math.Min(x0, x1); maxXMm = Math.Max(x0, x1);
            minYMm = Math.Min(y0, y1); maxYMm = Math.Max(y0, y1);
            minZMm = Math.Min(z0, z1); maxZMm = Math.Max(z0, z1);
            return true;
        }
    }
}
