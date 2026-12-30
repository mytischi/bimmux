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
    /// Tier-2 family Revit sketch CurveArray builders, extrusion side-face alignment, and type parameter sync helpers.
    /// </summary>
    internal static partial class BimBuilder
    {
        private static CurveArray BuildRevitExtrusionCurveArray(
            List<ParametricFormulaEngine.EvaluatedSketchCurve2D> curves,
            string plane,
            double sillMm,
            double shortTol)
        {
            XYZ MapPt(double uMm, double vMm)
            {
                var (x, y, z) = ParametricFormulaEngine.ProjectExtrusionSketchPoint3DMm(plane, uMm, vMm, sillMm);
                return new XYZ(x * Tier2MmToFt, y * Tier2MmToFt, z * Tier2MmToFt);
            }

            return BuildRevitSketchCurveArrayCore(curves, plane, MapPt, shortTol, "extrusion");
        }

        private static CurveArray BuildRevitBlendCurveArray(
            List<ParametricFormulaEngine.EvaluatedSketchCurve2D> curves,
            string plane,
            double wMm,
            double sillMm,
            double shortTol)
        {
            XYZ MapPt(double uMm, double vMm)
            {
                var (x, y, z) = ParametricFormulaEngine.ProjectBlendSketchPoint3DMm(plane, uMm, vMm, wMm, sillMm);
                return new XYZ(x * Tier2MmToFt, y * Tier2MmToFt, z * Tier2MmToFt);
            }

            return BuildRevitSketchCurveArrayCore(curves, plane, MapPt, shortTol, "blend");
        }

        private static CurveArray BuildRevitSketchCurveArrayCore(
            List<ParametricFormulaEngine.EvaluatedSketchCurve2D> curves,
            string plane,
            Func<double, double, XYZ> mapPt,
            double shortTol,
            string formLabel)
        {
            XYZ basisU = plane == "yz" ? XYZ.BasisY : XYZ.BasisX;
            XYZ basisV = plane == "xy" ? XYZ.BasisY : XYZ.BasisZ;
            double shortTolMm = shortTol * Tier2FtToMm;

            var ca = new CurveArray();
            foreach (var c in curves)
            {
                if (c.Kind == "line")
                {
                    XYZ p0 = mapPt(c.StartU, c.StartV);
                    XYZ p1 = mapPt(c.EndU, c.EndV);
                    if (p0.DistanceTo(p1) <= shortTol)
                        throw new InvalidOperationException($"Degenerate {formLabel} line segment shorter than ShortCurveTolerance ({p0.DistanceTo(p1) * Tier2FtToMm:F3} mm).");
                    ca.Append(Line.CreateBound(p0, p1));
                }
                else if (c.Kind == "arc")
                {
                    XYZ p0 = mapPt(c.StartU, c.StartV);
                    XYZ p1 = mapPt(c.EndU, c.EndV);
                    XYZ pm = mapPt(c.MidU, c.MidV);
                    if (p0.DistanceTo(p1) <= shortTol)
                        throw new InvalidOperationException($"Degenerate {formLabel} arc chord shorter than ShortCurveTolerance.");
                    var arcKind = ParametricFormulaEngine.ClassifyArcForRevit(
                        c.StartU, c.StartV, c.MidU, c.MidV, c.EndU, c.EndV,
                        shortTolMm, out string arcErr);
                    if (arcKind == ParametricFormulaEngine.RevitArcBuildKind.Invalid)
                        throw new InvalidOperationException($"Invalid {formLabel} arc segment: {arcErr}");
                    if (arcKind == ParametricFormulaEngine.RevitArcBuildKind.LineFallback
                        || p0.DistanceTo(pm) <= shortTol
                        || p1.DistanceTo(pm) <= shortTol)
                    {
                        ca.Append(Line.CreateBound(p0, p1));
                    }
                    else
                    {
                        ca.Append(Arc.Create(p0, p1, pm));
                    }
                }
                else if (c.Kind == "elliptical_arc")
                {
                    XYZ center = mapPt(c.CenterU, c.CenterV);
                    double rxFt = c.RxMm * Tier2MmToFt;
                    double ryFt = c.RyMm * Tier2MmToFt;
                    if (rxFt <= shortTol || ryFt <= shortTol)
                        throw new InvalidOperationException($"Degenerate {formLabel} elliptical_arc radius.");
                    double rotRad = c.RotationDeg * Math.PI / 180.0;
                    double cr = Math.Cos(rotRad);
                    double sr = Math.Sin(rotRad);
                    XYZ xAxis = (basisU * cr + basisV * sr).Normalize();
                    XYZ yAxis = (basisU * (-sr) + basisV * cr).Normalize();
                    double a0 = c.StartDeg * Math.PI / 180.0;
                    double a1 = c.EndDeg * Math.PI / 180.0;
                    Curve ell = a1 > a0
                        ? Ellipse.CreateCurve(center, rxFt, ryFt, xAxis, yAxis, a0, a1)
                        : Ellipse.CreateCurve(center, rxFt, ryFt, xAxis, yAxis, a1, a0).CreateReversed();
                    ca.Append(ell);
                }
            }
            if (ca.Size < 2)
                throw new InvalidOperationException($"Revit {formLabel} requires at least 2 curve segments per contour.");
            return ca;
        }

        private static CurveArrArray MakeRectCurveArrArray(double x0, double y0, double x1, double y1, double z)
        {
            var loop = new CurveArray();
            var p0 = new XYZ(x0, y0, z);
            var p1 = new XYZ(x1, y0, z);
            var p2 = new XYZ(x1, y1, z);
            var p3 = new XYZ(x0, y1, z);
            loop.Append(Line.CreateBound(p0, p1));
            loop.Append(Line.CreateBound(p1, p2));
            loop.Append(Line.CreateBound(p2, p3));
            loop.Append(Line.CreateBound(p3, p0));
            var arr = new CurveArrArray();
            arr.Append(loop);
            return arr;
        }

        private static Reference FindExtrusionSideFace(Extrusion ext, XYZ expectedNormal, double expectedCoordFt, int axis)
        {
            var opt = new Options
            {
                ComputeReferences = true,
                IncludeNonVisibleObjects = true,
                DetailLevel = ViewDetailLevel.Fine
            };
            var geom = ext.get_Geometry(opt);
            if (geom == null) return null;

            Reference best = null;
            double bestDist = double.MaxValue;
            foreach (var obj in geom)
            {
                if (obj is Solid s && s.Faces.Size > 0)
                {
                    foreach (Face f in s.Faces)
                    {
                        // Solid extrusions have outward normals (+expectedNormal), whereas Void extrusions
                        // in Revit have inward-pointing planar face normals (-expectedNormal). Using Math.Abs
                        // matches both while exact coordinate filtering distinguishes opposite side faces.
                        if (f is PlanarFace pf && Math.Abs(pf.FaceNormal.DotProduct(expectedNormal)) > 0.99)
                        {
                            double c = axis == 0 ? pf.Origin.X : (axis == 1 ? pf.Origin.Y : pf.Origin.Z);
                            double d = Math.Abs(c - expectedCoordFt);
                            if (d < bestDist && d < 5.0 * Tier2MmToFt)
                            {
                                bestDist = d;
                                best = pf.Reference;
                            }
                        }
                    }
                }
            }
            return best;
        }

        private static void AlignExtrusionSideFaces(
            Document famDoc,
            View planView,
            Extrusion ext,
            ReferencePlane rpX0,
            ReferencePlane rpX1,
            ReferencePlane rpY0,
            ReferencePlane rpY1,
            double x0Ft,
            double x1Ft,
            double y0Ft,
            double y1Ft,
            string formId)
        {
            var fL = FindExtrusionSideFace(ext, -XYZ.BasisX, x0Ft, 0);
            var fR = FindExtrusionSideFace(ext,  XYZ.BasisX, x1Ft, 0);
            var fI = FindExtrusionSideFace(ext, -XYZ.BasisY, y0Ft, 1);
            var fE = FindExtrusionSideFace(ext,  XYZ.BasisY, y1Ft, 1);

            if (fL == null || fR == null || fI == null || fE == null)
                throw new InvalidOperationException($"Could not locate all 4 side faces on {formId} (L={fL != null}, R={fR != null}, I={fI != null}, E={fE != null}).");

            famDoc.FamilyCreate.NewAlignment(planView, rpX0.GetReference(), fL).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(planView, rpX1.GetReference(), fR).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(planView, rpY0.GetReference(), fI).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(planView, rpY1.GetReference(), fE).IsLocked = true;
        }

        private static void ApplyTypeValuesToFamilyManager(
            BimBuildContext b,
            Document famDoc,
            FamilyManager famMgr,
            List<Dictionary<string, object>> paramDefs,
            Dictionary<string, FamilyParameter> paramMap,
            Dictionary<string, object> typeOverrides,
            string defKey)
        {
            foreach (var pd in paramDefs)
            {
                string pn = JsonCodec.GetString(pd, "name")?.Trim();
                if (!string.IsNullOrEmpty(pn) && pd.TryGetValue("default", out var defVal) && defVal != null &&
                    paramMap.TryGetValue(pn, out var fp))
                {
                    TrySetFamilyManagerValueWithMaterial(b, famDoc, famMgr, fp, defVal, b.Ctx, defKey);
                }
            }
            if (typeOverrides != null)
            {
                foreach (var kv in typeOverrides)
                {
                    if (paramMap.TryGetValue(kv.Key, out var fp))
                        TrySetFamilyManagerValueWithMaterial(b, famDoc, famMgr, fp, kv.Value, b.Ctx, defKey);
                }
            }
        }

        private static void TrySetFamilyManagerValueWithMaterial(
            BimBuildContext b,
            Document famDoc,
            FamilyManager famMgr,
            FamilyParameter fp,
            object rawVal,
            CoordContext ctx,
            string defKey)
        {
            if (fp == null || rawVal == null || fp.IsReadOnly)
                return;
            if (fp.StorageType == StorageType.ElementId)
            {
                string matName = Convert.ToString(rawVal)?.Trim();
                if (!string.IsNullOrEmpty(matName))
                {
                    var matId = ResolveOrCreateFamilyMaterial(b, famDoc, matName, defKey);
                    if (matId != null && matId != ElementId.InvalidElementId)
                    {
                        try { famMgr.Set(fp, matId); } catch { }
                    }
                }
                return;
            }
            TrySetFamilyManagerValue(famMgr, fp, rawVal, ctx);
        }

        /// <summary>
        /// After a lossless reload (`overwriteParameterValues = false`), selectively syncs ONLY IR-owned
        /// parameter values onto loaded FamilySymbols while leaving coordinator parameters untouched
        /// (`Type Comments`, `Fire Rating`, `Keynote`, `Cost`, `Mark`, etc.).
        /// </summary>
        private static void SyncIrOwnedTypeParametersOnLoadedFamily(
            BimBuildContext b,
            Family family,
            Dictionary<string, object> def,
            string defKey)
        {
            if (family == null || !family.IsValidObject || def == null)
                return;
            if (!def.TryGetValue("types", out var tObj) || !(tObj is IList<object> typesList))
                return;

            var symbols = family.GetFamilySymbolIds()
                .Select(id => b.Doc.GetElement(id) as FamilySymbol)
                .Where(s => s != null && s.IsValidObject)
                .ToList();

            var defaultParams = new Dictionary<string, object>(StringComparer.OrdinalIgnoreCase);
            if (def.TryGetValue("parameters", out var pObj) && pObj is IList<object> pList)
            {
                foreach (var pd in pList.OfType<Dictionary<string, object>>())
                {
                    string pn = JsonCodec.GetString(pd, "name")?.Trim();
                    string scope = JsonCodec.GetString(pd, "scope", "type");
                    if (!string.IsNullOrEmpty(pn) && !string.Equals(scope, "instance", StringComparison.OrdinalIgnoreCase) &&
                        pd.TryGetValue("default", out var dv) && dv != null)
                    {
                        defaultParams[pn] = dv;
                    }
                }
            }

            foreach (var td in typesList.OfType<Dictionary<string, object>>())
            {
                string tName = JsonCodec.GetString(td, "name")?.Trim();
                if (string.IsNullOrEmpty(tName)) continue;
                var sym = symbols.FirstOrDefault(s => string.Equals(s.Name, tName, StringComparison.OrdinalIgnoreCase));
                if (sym == null) continue;

                var merged = new Dictionary<string, object>(defaultParams, StringComparer.OrdinalIgnoreCase);
                var overrides = JsonCodec.GetObject(td, "values");
                if (overrides != null)
                {
                    foreach (var kv in overrides)
                        merged[kv.Key] = kv.Value;
                }

                foreach (var kv in merged)
                {
                    TrySetSymbolParameterLocaleSafe(b, sym, kv.Key, kv.Value, $"{defKey}:{tName}");
                }
            }
        }

        private static void TrySetSymbolParameterLocaleSafe(
            BimBuildContext b,
            FamilySymbol sym,
            string paramName,
            object rawVal,
            string ctxKey)
        {
            if (sym == null || string.IsNullOrWhiteSpace(paramName) || rawVal == null)
                return;

            Parameter p = sym.LookupParameter(paramName);
            if (p == null)
            {
                if (paramName.Equals("Width", StringComparison.OrdinalIgnoreCase))
                    p = sym.get_Parameter(BuiltInParameter.DOOR_WIDTH) ?? sym.get_Parameter(BuiltInParameter.FAMILY_WIDTH_PARAM);
                else if (paramName.Equals("Height", StringComparison.OrdinalIgnoreCase))
                    p = sym.get_Parameter(BuiltInParameter.DOOR_HEIGHT) ?? sym.get_Parameter(BuiltInParameter.FAMILY_HEIGHT_PARAM) ?? sym.get_Parameter(BuiltInParameter.FURNITURE_HEIGHT);
            }

            if (p == null || p.IsReadOnly)
                return;

            if (p.StorageType == StorageType.ElementId)
            {
                string matName = Convert.ToString(rawVal)?.Trim();
                if (!string.IsNullOrEmpty(matName) && b.MaterialsByName.TryGetValue(matName, out var mat))
                {
                    try { p.Set(mat.Id); } catch { }
                }
                return;
            }

            TrySetParameter(b, sym, p.Definition.Name, rawVal, ctxKey);
        }
    }
}
