using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Text;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed 2D symbolic curve planning and visibility rule helpers.
    /// </summary>
    internal static partial class ParametricFormulaEngine
    {
        internal const double DefaultDotSymbolRadiusMm = 15.0;
        internal const double MmToFeet = 1.0 / 304.8;
        internal const double MetersToFeet = 1.0 / 0.3048;

        internal static double ResolveSymbolUnitToFeet(bool isParametricSymbol, string docUnits)
        {
            if (isParametricSymbol)
                return MmToFeet;
            string u = (docUnits ?? "mm").Trim().ToLowerInvariant();
            return u == "m" ? MetersToFeet : MmToFeet;
        }

        internal static bool TryPlanSymbolicCurves2DFeet(
            Dictionary<string, object> sym,
            bool isParametricSymbol,
            string docUnits,
            IEnumerable<string> knownNames,
            IReadOnlyDictionary<string, double> varsMm,
            double shortCurveTolFt,
            out List<PlannedSymbolicCurve2D> curvesFt,
            out string errorReason)
        {
            curvesFt = new List<PlannedSymbolicCurve2D>();
            double toFeet = ResolveSymbolUnitToFeet(isParametricSymbol, docUnits);
            double defaultDotRadiusInUnits = (DefaultDotSymbolRadiusMm * MmToFeet) / toFeet;
            double minRadiusInUnits = Math.Max(shortCurveTolFt / toFeet, 1e-6);

            bool passFormulaVars = isParametricSymbol || Math.Abs(toFeet - MmToFeet) < 1e-9;
            if (!TryPlanSymbolicCurves2D(
                    sym,
                    passFormulaVars ? knownNames : null,
                    passFormulaVars ? varsMm : null,
                    out var rawCurves,
                    out errorReason,
                    defaultDotRadius: defaultDotRadiusInUnits,
                    minRadius: minRadiusInUnits))
            {
                return false;
            }

            foreach (var c in rawCurves)
            {
                curvesFt.Add(new PlannedSymbolicCurve2D
                {
                    Kind = c.Kind,
                    StartX = c.StartX * toFeet,
                    StartY = c.StartY * toFeet,
                    EndX = c.EndX * toFeet,
                    EndY = c.EndY * toFeet,
                    MidX = c.MidX * toFeet,
                    MidY = c.MidY * toFeet
                });
            }
            return curvesFt.Count > 0;
        }

        internal sealed class PlannedSymbolicCurve2D
        {
            public string Kind { get; set; } // "line" or "arc"
            public double StartX { get; set; }
            public double StartY { get; set; }
            public double EndX { get; set; }
            public double EndY { get; set; }
            public double MidX { get; set; }
            public double MidY { get; set; }
        }

        internal sealed class PlannedSymbolVisibility
        {
            public bool HasVisibilityControl { get; set; }
            public bool IsStaticallyHidden { get; set; }
            public string DirectParameterName { get; set; }
            public string FormulaExpression { get; set; }
        }

        internal static List<PlannedSymbolicCurve2D> SplitCircleToHalfArcsMm(double cx, double cy, double radius)
        {
            // Revit FamilyCreate.NewSymbolicCurve requires bounded curves; full 2*pi arcs are split into two 180-deg arcs.
            return new List<PlannedSymbolicCurve2D>(2)
            {
                new PlannedSymbolicCurve2D
                {
                    Kind = "arc",
                    StartX = cx + radius,
                    StartY = cy,
                    MidX = cx,
                    MidY = cy + radius,
                    EndX = cx - radius,
                    EndY = cy
                },
                new PlannedSymbolicCurve2D
                {
                    Kind = "arc",
                    StartX = cx - radius,
                    StartY = cy,
                    MidX = cx,
                    MidY = cy - radius,
                    EndX = cx + radius,
                    EndY = cy
                }
            };
        }

        private static bool TryEvalSymbolPoint2D(
            Dictionary<string, object> sym,
            string[] xKeys,
            string[] yKeys,
            string[] arrKeys,
            IEnumerable<string> knownNames,
            IReadOnlyDictionary<string, double> vars,
            out double x,
            out double y)
        {
            x = 0.0;
            y = 0.0;
            if (sym == null) return false;
            int pairCount = Math.Min(xKeys.Length, yKeys.Length);
            for (int i = 0; i < pairCount; i++)
            {
                if (sym.TryGetValue(xKeys[i], out var xo) && sym.TryGetValue(yKeys[i], out var yo) &&
                    TryEvalRawExpr(xo, knownNames, vars, out x) &&
                    TryEvalRawExpr(yo, knownNames, vars, out y))
                {
                    return true;
                }
            }
            foreach (var ak in arrKeys)
            {
                if (sym.TryGetValue(ak, out var ao) && TryEvalPt2(ao, knownNames, vars, out x, out y))
                    return true;
            }
            return false;
        }

        internal static bool TryPlanSymbolicCurves2D(
            Dictionary<string, object> sym,
            IEnumerable<string> knownNames,
            IReadOnlyDictionary<string, double> vars,
            out List<PlannedSymbolicCurve2D> curves,
            out string errorReason,
            double defaultDotRadius = DefaultDotSymbolRadiusMm,
            double minRadius = 0.5)
        {
            curves = new List<PlannedSymbolicCurve2D>();
            errorReason = null;
            if (sym == null)
            {
                errorReason = "null symbol entry";
                return false;
            }

            string kind = (JsonCodec.GetString(sym, "type", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            if (kind == "line")
            {
                double x0, y0, x1, y1;
                bool ok = false;
                if (sym.TryGetValue("x0", out var x0o) && sym.TryGetValue("y0", out var y0o) &&
                    sym.TryGetValue("x1", out var x1o) && sym.TryGetValue("y1", out var y1o) &&
                    TryEvalRawExpr(x0o, knownNames, vars, out x0) &&
                    TryEvalRawExpr(y0o, knownNames, vars, out y0) &&
                    TryEvalRawExpr(x1o, knownNames, vars, out x1) &&
                    TryEvalRawExpr(y1o, knownNames, vars, out y1))
                {
                    ok = true;
                }
                else if (sym.TryGetValue("start", out var sObj) && sym.TryGetValue("end", out var eObj) &&
                         TryEvalPt2(sObj, knownNames, vars, out x0, out y0) &&
                         TryEvalPt2(eObj, knownNames, vars, out x1, out y1))
                {
                    ok = true;
                }
                else
                {
                    x0 = y0 = x1 = y1 = 0.0;
                }

                if (!ok)
                {
                    errorReason = "missing or invalid line endpoints";
                    return false;
                }
                double dx = x1 - x0;
                double dy = y1 - y0;
                if (Math.Sqrt(dx * dx + dy * dy) <= Math.Min(minRadius, 1e-4))
                {
                    errorReason = "degenerate zero-length line";
                    return false;
                }
                curves.Add(new PlannedSymbolicCurve2D
                {
                    Kind = "line",
                    StartX = x0,
                    StartY = y0,
                    EndX = x1,
                    EndY = y1,
                    MidX = 0.5 * (x0 + x1),
                    MidY = 0.5 * (y0 + y1)
                });
                return true;
            }

            if (kind == "arc")
            {
                if (!TryEvalSymbolPoint2D(sym, new[] { "cx", "x" }, new[] { "cy", "y" }, new[] { "center", "centre" }, knownNames, vars, out double cx, out double cy))
                {
                    errorReason = "missing or invalid arc center";
                    return false;
                }
                if (!sym.TryGetValue("radius", out var rObj) || !TryEvalRawExpr(rObj, knownNames, vars, out double r) || r <= minRadius)
                {
                    errorReason = "missing or degenerate arc radius";
                    return false;
                }
                double a0Deg = 0.0;
                if (sym.TryGetValue("start_deg", out var sDegObj) && sDegObj != null)
                {
                    if (!TryEvalRawExpr(sDegObj, knownNames, vars, out a0Deg))
                    {
                        errorReason = "invalid arc start_deg";
                        return false;
                    }
                }
                double a1Deg = 90.0;
                if (sym.TryGetValue("end_deg", out var eDegObj) && eDegObj != null)
                {
                    if (!TryEvalRawExpr(eDegObj, knownNames, vars, out a1Deg))
                    {
                        errorReason = "invalid arc end_deg";
                        return false;
                    }
                }
                double spanDeg = a1Deg - a0Deg;
                if (Math.Abs(spanDeg) <= 1e-3)
                {
                    errorReason = "degenerate zero-sweep arc";
                    return false;
                }
                if (Math.Abs(spanDeg) >= 359.5)
                {
                    curves.AddRange(SplitCircleToHalfArcsMm(cx, cy, r));
                    return true;
                }

                double a0Rad = a0Deg * Math.PI / 180.0;
                double a1Rad = a1Deg * Math.PI / 180.0;
                double midRad = 0.5 * (a0Rad + a1Rad);
                curves.Add(new PlannedSymbolicCurve2D
                {
                    Kind = "arc",
                    StartX = cx + r * Math.Cos(a0Rad),
                    StartY = cy + r * Math.Sin(a0Rad),
                    MidX = cx + r * Math.Cos(midRad),
                    MidY = cy + r * Math.Sin(midRad),
                    EndX = cx + r * Math.Cos(a1Rad),
                    EndY = cy + r * Math.Sin(a1Rad)
                });
                return true;
            }

            if (kind == "circle")
            {
                if (!TryEvalSymbolPoint2D(sym, new[] { "cx", "x" }, new[] { "cy", "y" }, new[] { "center", "centre" }, knownNames, vars, out double cx, out double cy))
                {
                    errorReason = "missing or invalid circle center";
                    return false;
                }
                if (!sym.TryGetValue("radius", out var rObj) || !TryEvalRawExpr(rObj, knownNames, vars, out double r) || r <= minRadius)
                {
                    errorReason = "missing or degenerate circle radius";
                    return false;
                }
                curves.AddRange(SplitCircleToHalfArcsMm(cx, cy, r));
                return true;
            }

            if (kind == "dot")
            {
                if (!TryEvalSymbolPoint2D(sym, new[] { "cx", "x" }, new[] { "cy", "y" }, new[] { "center", "centre", "at", "point" }, knownNames, vars, out double cx, out double cy))
                {
                    errorReason = "missing or invalid dot center";
                    return false;
                }
                double r = defaultDotRadius;
                if (sym.TryGetValue("radius", out var rObj) && rObj != null)
                {
                    if (!TryEvalRawExpr(rObj, knownNames, vars, out r))
                    {
                        errorReason = "invalid dot radius";
                        return false;
                    }
                }
                if (r <= Math.Min(minRadius, 0.1))
                {
                    errorReason = "degenerate dot radius";
                    return false;
                }
                curves.AddRange(SplitCircleToHalfArcsMm(cx, cy, r));
                return true;
            }

            errorReason = $"unsupported symbol type '{kind}'";
            return false;
        }

        internal static PlannedSymbolVisibility PlanSymbolVisibility(
            Dictionary<string, object> sym,
            IEnumerable<string> knownYesNoParamNames = null)
        {
            var result = new PlannedSymbolVisibility();
            if (sym == null) return result;

            object visObj = null;
            if (!sym.TryGetValue("visible", out visObj) || visObj == null)
            {
                if (!sym.TryGetValue("visible_param", out visObj) || visObj == null)
                    return result;
            }

            if (visObj is bool b)
            {
                if (!b)
                {
                    result.HasVisibilityControl = true;
                    result.IsStaticallyHidden = true;
                }
                return result;
            }

            if (visObj is string s)
            {
                string trimmed = s.Trim();
                if (string.IsNullOrEmpty(trimmed) || trimmed.Equals("true", StringComparison.OrdinalIgnoreCase))
                    return result;
                if (trimmed.Equals("false", StringComparison.OrdinalIgnoreCase))
                {
                    result.HasVisibilityControl = true;
                    result.IsStaticallyHidden = true;
                    return result;
                }

                result.HasVisibilityControl = true;
                bool hasOperators = trimmed.IndexOfAny(new[] { '<', '>', '=', '!', '+', '-', '*', '/', '(', ')', ',' }) >= 0;
                if (!hasOperators)
                {
                    string canonical = trimmed;
                    if (knownYesNoParamNames != null)
                    {
                        foreach (var kp in knownYesNoParamNames)
                        {
                            if (!string.IsNullOrWhiteSpace(kp) && string.Equals(kp.Trim(), trimmed, StringComparison.OrdinalIgnoreCase))
                            {
                                canonical = kp.Trim();
                                break;
                            }
                        }
                    }
                    result.DirectParameterName = canonical;
                    result.FormulaExpression = canonical;
                }
                else
                {
                    result.FormulaExpression = trimmed;
                }
                return result;
            }

            try
            {
                double num = Convert.ToDouble(visObj, CultureInfo.InvariantCulture);
                if (Math.Abs(num) <= 1e-9)
                {
                    result.HasVisibilityControl = true;
                    result.IsStaticallyHidden = true;
                }
            }
            catch
            {
                // Non-numeric / non-string / non-bool visibility values default to visible.
            }
            return result;
        }
    }
}
