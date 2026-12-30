using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Tier-2 family flex-gate bounding-box measurement and expected-span evaluation helpers.
    /// </summary>
    internal static partial class BimBuilder
    {
        private static string ReadExprString(Dictionary<string, object> dict, string key)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || val == null)
                return "0";
            if (val is string s) return string.IsNullOrWhiteSpace(s) ? "0" : s.Trim();
            return Convert.ToDouble(val, CultureInfo.InvariantCulture).ToString("0.####", CultureInfo.InvariantCulture);
        }

        private static bool TryExtractNumericMm(object rawVal, out double mm)
        {
            mm = 0.0;
            if (rawVal == null) return false;
            object inner = rawVal;
            string unit = null;
            if (rawVal is Dictionary<string, object> dict && dict.TryGetValue("value", out var v))
            {
                inner = v;
                unit = JsonCodec.GetString(dict, "unit", string.Empty);
            }
            if (inner == null || inner is bool || inner is string) return false;
            try
            {
                double val = Convert.ToDouble(inner, CultureInfo.InvariantCulture);
                if (double.IsNaN(val) || double.IsInfinity(val)) return false;
                if (string.Equals(unit, "m", StringComparison.OrdinalIgnoreCase)) val *= 1000.0;
                else if (string.Equals(unit, "cm", StringComparison.OrdinalIgnoreCase)) val *= 10.0;
                else if (string.Equals(unit, "ft", StringComparison.OrdinalIgnoreCase)) val *= 304.8;
                mm = val;
                return true;
            }
            catch { return false; }
        }

        internal readonly struct MeasuredFormBboxRecord
        {
            public long Id { get; }
            public string FormKind { get; }
            public bool IsSolid { get; }
            public bool IsTemplate { get; }
            public bool HasBoundingBox { get; }
            public double MinXFt { get; }
            public double MaxXFt { get; }
            public double MinYFt { get; }
            public double MaxYFt { get; }
            public double MinZFt { get; }
            public double MaxZFt { get; }

            public MeasuredFormBboxRecord(
                long id,
                string formKind,
                bool isSolid,
                bool isTemplate,
                bool hasBoundingBox,
                double minXFt,
                double maxXFt,
                double minYFt,
                double maxYFt,
                double minZFt,
                double maxZFt)
            {
                Id = id;
                FormKind = formKind ?? string.Empty;
                IsSolid = isSolid;
                IsTemplate = isTemplate;
                HasBoundingBox = hasBoundingBox;
                MinXFt = minXFt;
                MaxXFt = maxXFt;
                MinYFt = minYFt;
                MaxYFt = maxYFt;
                MinZFt = minZFt;
                MaxZFt = maxZFt;
            }

            public static MeasuredFormBboxRecord FromMm(
                long id,
                string formKind,
                bool isSolid,
                double minXMm, double maxXMm,
                double minYMm, double maxYMm,
                double minZMm, double maxZMm,
                bool isTemplate = false)
            {
                return new MeasuredFormBboxRecord(
                    id,
                    formKind,
                    isSolid,
                    isTemplate,
                    hasBoundingBox: true,
                    minXMm * Tier2MmToFt, maxXMm * Tier2MmToFt,
                    minYMm * Tier2MmToFt, maxYMm * Tier2MmToFt,
                    minZMm * Tier2MmToFt, maxZMm * Tier2MmToFt);
            }
        }

        internal sealed class FlexGateBboxResult
        {
            public bool Passed { get; set; }
            public string FailureReason { get; set; }
            public int SolidCount { get; set; }
            public double ActualSpanXMm { get; set; }
            public double ActualSpanYMm { get; set; }
            public double ActualSpanZMm { get; set; }
        }

        private static bool IsValidRevitBoundingBox(BoundingBoxXYZ bb)
        {
            if (bb == null || bb.Min == null || bb.Max == null)
                return false;
            double minX = bb.Min.X, maxX = bb.Max.X;
            double minY = bb.Min.Y, maxY = bb.Max.Y;
            double minZ = bb.Min.Z, maxZ = bb.Max.Z;
            if (double.IsNaN(minX) || double.IsInfinity(minX) || double.IsNaN(maxX) || double.IsInfinity(maxX) ||
                double.IsNaN(minY) || double.IsInfinity(minY) || double.IsNaN(maxY) || double.IsInfinity(maxY) ||
                double.IsNaN(minZ) || double.IsInfinity(minZ) || double.IsNaN(maxZ) || double.IsInfinity(maxZ))
                return false;
            if (minX > maxX || minY > maxY || minZ > maxZ)
                return false;
            if (Math.Abs(minX) > 1e7 || Math.Abs(maxX) > 1e7 ||
                Math.Abs(minY) > 1e7 || Math.Abs(maxY) > 1e7 ||
                Math.Abs(minZ) > 1e7 || Math.Abs(maxZ) > 1e7)
                return false;
            return true;
        }

        private static BoundingBoxXYZ NormalizeRevitBoundingBox(BoundingBoxXYZ bb)
        {
            if (!IsValidRevitBoundingBox(bb))
                return null;
            var tr = bb.Transform;
            if (tr == null || tr.IsIdentity)
                return bb;

            double minX = double.MaxValue, maxX = double.MinValue;
            double minY = double.MaxValue, maxY = double.MinValue;
            double minZ = double.MaxValue, maxZ = double.MinValue;
            double[] xs = { bb.Min.X, bb.Max.X };
            double[] ys = { bb.Min.Y, bb.Max.Y };
            double[] zs = { bb.Min.Z, bb.Max.Z };
            for (int ix = 0; ix < 2; ix++)
            for (int iy = 0; iy < 2; iy++)
            for (int iz = 0; iz < 2; iz++)
            {
                var p = tr.OfPoint(new XYZ(xs[ix], ys[iy], zs[iz]));
                if (p.X < minX) minX = p.X; if (p.X > maxX) maxX = p.X;
                if (p.Y < minY) minY = p.Y; if (p.Y > maxY) maxY = p.Y;
                if (p.Z < minZ) minZ = p.Z; if (p.Z > maxZ) maxZ = p.Z;
            }
            var norm = new BoundingBoxXYZ
            {
                Min = new XYZ(minX, minY, minZ),
                Max = new XYZ(maxX, maxY, maxZ),
                Transform = Transform.Identity
            };
            return IsValidRevitBoundingBox(norm) ? norm : null;
        }

        /// <summary>
        /// Reads a tight model-space bounding box for any <see cref="GenericForm"/> (<see cref="Extrusion"/>,
        /// <see cref="Blend"/>, <see cref="Sweep"/>, <see cref="Revolution"/>, <see cref="SweptBlend"/>).
        /// Preserves existing <c>get_BoundingBox(null)</c> behavior for solid extrusions while falling back to
        /// <c>get_Geometry(opt)?.GetBoundingBox()</c> when <c>get_BoundingBox(null)</c> is null/invalid or
        /// potentially loose on curved/non-extrusion forms.
        /// </summary>
        private static BoundingBoxXYZ TryGetGenericFormBoundingBox(GenericForm gf, Options geomOpt)
        {
            if (gf == null)
                return null;

            BoundingBoxXYZ elemBb = null;
            try { elemBb = NormalizeRevitBoundingBox(gf.get_BoundingBox(null)); } catch { }

            if (gf is Extrusion && elemBb != null)
                return elemBb;

            BoundingBoxXYZ geomBb = null;
            try
            {
                var geom = gf.get_Geometry(geomOpt);
                if (geom != null)
                {
                    bool hasSolid = false;
                    foreach (GeometryObject go in geom)
                    {
                        if (go is Solid s && s.Volume > 1e-9)
                        {
                            hasSolid = true;
                            break;
                        }
                    }
                    if (hasSolid)
                        geomBb = NormalizeRevitBoundingBox(geom.GetBoundingBox());
                }
            }
            catch { }

            return geomBb ?? elemBb;
        }

        /// <summary>
        /// Pure-managed aggregator for solid <c>GenericForm</c> bounding boxes (ignoring void and template forms).
        /// </summary>
        internal static bool TryAggregateSolidFormSpansMm(
            IReadOnlyList<MeasuredFormBboxRecord> measuredForms,
            out int solidCount,
            out double spanXMm,
            out double spanYMm,
            out double spanZMm)
        {
            solidCount = 0;
            spanXMm = 0.0;
            spanYMm = 0.0;
            spanZMm = 0.0;

            if (measuredForms == null || measuredForms.Count == 0)
                return false;

            double minX = double.MaxValue, maxX = double.MinValue;
            double minY = double.MaxValue, maxY = double.MinValue;
            double minZ = double.MaxValue, maxZ = double.MinValue;
            int bboxCount = 0;

            foreach (var f in measuredForms)
            {
                if (!f.IsSolid || f.IsTemplate)
                    continue;
                solidCount++;

                if (!f.HasBoundingBox)
                    continue;
                if (double.IsNaN(f.MinXFt) || double.IsInfinity(f.MinXFt) || double.IsNaN(f.MaxXFt) || double.IsInfinity(f.MaxXFt) ||
                    double.IsNaN(f.MinYFt) || double.IsInfinity(f.MinYFt) || double.IsNaN(f.MaxYFt) || double.IsInfinity(f.MaxYFt) ||
                    double.IsNaN(f.MinZFt) || double.IsInfinity(f.MinZFt) || double.IsNaN(f.MaxZFt) || double.IsInfinity(f.MaxZFt))
                    continue;
                if (f.MinXFt > f.MaxXFt || f.MinYFt > f.MaxYFt || f.MinZFt > f.MaxZFt)
                    continue;

                if (f.MinXFt < minX) minX = f.MinXFt;
                if (f.MaxXFt > maxX) maxX = f.MaxXFt;
                if (f.MinYFt < minY) minY = f.MinYFt;
                if (f.MaxYFt > maxY) maxY = f.MaxYFt;
                if (f.MinZFt < minZ) minZ = f.MinZFt;
                if (f.MaxZFt > maxZ) maxZ = f.MaxZFt;
                bboxCount++;
            }

            if (bboxCount == 0)
                return false;

            spanXMm = Math.Round((maxX - minX) * Tier2FtToMm, 2);
            spanYMm = Math.Round((maxY - minY) * Tier2FtToMm, 2);
            spanZMm = Math.Round((maxZ - minZ) * Tier2FtToMm, 2);
            return true;
        }

        /// <summary>
        /// Pure-managed STRICT FLEX GATE validator comparing aggregated solid <c>GenericForm</c> X/Y/Z spans
        /// against AST-evaluated expected dimensions (ignoring void and template forms).
        /// </summary>
        internal static FlexGateBboxResult EvaluateFlexGateBbox(
            string typeName,
            int compiledParametricForms,
            IReadOnlyList<MeasuredFormBboxRecord> measuredForms,
            double? expectedSpanXMm,
            double? expectedSpanYMm,
            double? expectedSpanZMm,
            double flexToleranceMm)
        {
            TryAggregateSolidFormSpansMm(
                measuredForms,
                out int solidCount,
                out double actualX,
                out double actualY,
                out double actualZ);

            var result = new FlexGateBboxResult
            {
                Passed = true,
                FailureReason = null,
                SolidCount = solidCount,
                ActualSpanXMm = actualX,
                ActualSpanYMm = actualY,
                ActualSpanZMm = actualZ
            };

            if (compiledParametricForms <= 0 || solidCount <= 0)
                return result;

            if (expectedSpanXMm.HasValue && Math.Abs(actualX - expectedSpanXMm.Value) > flexToleranceMm)
            {
                result.Passed = false;
                result.FailureReason = FormattableString.Invariant(
                    $"flex_bbox_x_mismatch:{typeName}:actual={actualX},expected={expectedSpanXMm.Value:F1}");
                return result;
            }
            if (expectedSpanYMm.HasValue && Math.Abs(actualY - expectedSpanYMm.Value) > flexToleranceMm)
            {
                result.Passed = false;
                result.FailureReason = FormattableString.Invariant(
                    $"flex_bbox_y_mismatch:{typeName}:actual={actualY},expected={expectedSpanYMm.Value:F1}");
                return result;
            }
            if (expectedSpanZMm.HasValue && Math.Abs(actualZ - expectedSpanZMm.Value) > flexToleranceMm)
            {
                result.Passed = false;
                result.FailureReason = FormattableString.Invariant(
                    $"flex_bbox_z_mismatch:{typeName}:actual={actualZ},expected={expectedSpanZMm.Value:F1}");
                return result;
            }

            return result;
        }

        internal static void ComputeExpectedFormSpanMm(
            List<Dictionary<string, object>> formDefs,
            Dictionary<string, double> varsMm,
            out double? spanX,
            out double? spanZ)
        {
            ComputeExpectedFormSpanMm(formDefs, varsMm, out spanX, out _, out spanZ);
        }

        internal static void ComputeExpectedFormSpanMm(
            List<Dictionary<string, object>> formDefs,
            Dictionary<string, double> varsMm,
            out double? spanX,
            out double? spanY,
            out double? spanZ)
        {
            spanX = null;
            spanY = null;
            spanZ = null;
            if (formDefs == null || formDefs.Count == 0)
                return;

            double minX = double.MaxValue, maxX = double.MinValue;
            double minY = double.MaxValue, maxY = double.MinValue;
            double minZ = double.MaxValue, maxZ = double.MinValue;
            int countXZ = 0;
            int countY = 0;
            var known = varsMm != null ? varsMm.Keys.ToList() : new List<string>();

            foreach (var fd in formDefs)
            {
                if (fd == null || JsonCodec.GetBool(fd, "is_void", false)) continue;
                string kind = (JsonCodec.GetString(fd, "kind", "box_extrusion") ?? "box_extrusion").Trim().ToLowerInvariant();
                if (kind == "box_extrusion" ||
                    (kind == "extrusion" && (fd.ContainsKey("x0") || fd.ContainsKey("x1") || fd.ContainsKey("z0") || fd.ContainsKey("z1"))))
                {
                    try
                    {
                        double x0 = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(ReadExprString(fd, "x0"), known), varsMm);
                        double x1 = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(ReadExprString(fd, "x1"), known), varsMm);
                        double z0 = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(ReadExprString(fd, "z0"), known), varsMm);
                        double z1 = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(ReadExprString(fd, "z1"), known), varsMm);
                        minX = Math.Min(minX, Math.Min(x0, x1));
                        maxX = Math.Max(maxX, Math.Max(x0, x1));
                        minZ = Math.Min(minZ, Math.Min(z0, z1));
                        maxZ = Math.Max(maxZ, Math.Max(z0, z1));
                        countXZ++;

                        if (fd.ContainsKey("y0") || fd.ContainsKey("y1"))
                        {
                            double y0 = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(ReadExprString(fd, "y0"), known), varsMm);
                            double y1 = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(ReadExprString(fd, "y1"), known), varsMm);
                            minY = Math.Min(minY, Math.Min(y0, y1));
                            maxY = Math.Max(maxY, Math.Max(y0, y1));
                            countY++;
                        }
                    }
                    catch { }
                }
                else if ((kind == "polygon_extrusion" || kind == "extrusion") &&
                         ParametricFormulaEngine.TryEvaluatePolygonExtrusion(fd, varsMm, out var ep))
                {
                    minX = Math.Min(minX, ep.MinXMm);
                    maxX = Math.Max(maxX, ep.MaxXMm);
                    minY = Math.Min(minY, ep.MinYMm);
                    maxY = Math.Max(maxY, ep.MaxYMm);
                    minZ = Math.Min(minZ, ep.MinZMm);
                    maxZ = Math.Max(maxZ, ep.MaxZMm);
                    countXZ++;
                    countY++;
                }
                else if (kind == "blend" &&
                         ParametricFormulaEngine.TryEvaluateBlend(fd, varsMm, out var eb, out _))
                {
                    minX = Math.Min(minX, eb.MinXMm);
                    maxX = Math.Max(maxX, eb.MaxXMm);
                    minY = Math.Min(minY, eb.MinYMm);
                    maxY = Math.Max(maxY, eb.MaxYMm);
                    minZ = Math.Min(minZ, eb.MinZMm);
                    maxZ = Math.Max(maxZ, eb.MaxZMm);
                    countXZ++;
                    countY++;
                }
                else if ((kind == "revolve" || kind == "revolution") &&
                         ParametricFormulaEngine.TryEvaluateRevolveBoundsMm(
                             fd, varsMm,
                             out double rMinX, out double rMaxX,
                             out double rMinY, out double rMaxY,
                             out double rMinZ, out double rMaxZ))
                {
                    minX = Math.Min(minX, rMinX);
                    maxX = Math.Max(maxX, rMaxX);
                    minY = Math.Min(minY, rMinY);
                    maxY = Math.Max(maxY, rMaxY);
                    minZ = Math.Min(minZ, rMinZ);
                    maxZ = Math.Max(maxZ, rMaxZ);
                    countXZ++;
                    countY++;
                }
                else if ((kind == "sweep" || kind == "swept_blend") &&
                         ParametricFormulaEngine.TryEvaluateSweepBoundsMm(
                             fd, varsMm,
                             out double sMinX, out double sMaxX,
                             out double sMinY, out double sMaxY,
                             out double sMinZ, out double sMaxZ))
                {
                    minX = Math.Min(minX, sMinX);
                    maxX = Math.Max(maxX, sMaxX);
                    minY = Math.Min(minY, sMinY);
                    maxY = Math.Max(maxY, sMaxY);
                    minZ = Math.Min(minZ, sMinZ);
                    maxZ = Math.Max(maxZ, sMaxZ);
                    countXZ++;
                    countY++;
                }
            }
            if (countXZ > 0)
            {
                spanX = Math.Round(maxX - minX, 2);
                spanZ = Math.Round(maxZ - minZ, 2);
                if (countY == countXZ)
                    spanY = Math.Round(maxY - minY, 2);
            }
        }
    }
}
