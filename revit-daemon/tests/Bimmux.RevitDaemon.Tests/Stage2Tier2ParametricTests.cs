using System;
using System.Collections.Generic;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless unit tests for ARC-67 (Stage 2 Tier-2 Parametric Family Compiler):
    /// - Multi-word parameter tokenization &amp; AST evaluation
    /// - Dimensional unit-aware Revit formula transpilation (`mm` on additive length literals, unitless scalar factors)
    /// - `min`/`max` -> Revit `if(...)` &amp; `<=`/`>=`/`!=` -> Revit `not(...)` rewrites
    /// - Wall Thickness reporting-parameter dependency detection
    /// - Canonical template datum recognition &amp; Tier 1 -> Tier 2 -> Tier 3 resolution cascade
    /// </summary>
    public class Stage2Tier2ParametricTests
    {
        [Fact]
        public void FormulaEngine_EvaluatesAllBimcraftStarterExpressionsAccurately()
        {
            var vars = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase)
            {
                ["Width"] = 1200.0,
                ["Height"] = 1500.0,
                ["Depth"] = 600.0,
                ["Frame Width"] = 50.0,
                ["Frame Depth"] = 90.0,
                ["Wall Thickness"] = 250.0,
                ["Leg Width"] = 60.0
            };
            var names = new List<string>(vars.Keys);

            Assert.Equal(-550.0, ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse("-Width / 2 + Frame Width", names), vars), 6);
            Assert.Equal(430.0, ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse("Width / 2 - Frame Width - 120", names), vars), 6);
            Assert.Equal(-45.0, ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse("-min(Frame Depth, Wall Thickness) / 2", names), vars), 6);
            Assert.Equal(540.0, ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse("(Width + 100) / 2 - 50 - Leg Width", names), vars), 6);
            Assert.False(ParametricFormulaEngine.EvaluateBool(ParametricFormulaEngine.Parse("Width > 1200", names), vars));
            Assert.True(ParametricFormulaEngine.EvaluateBool(ParametricFormulaEngine.Parse("Width <= 1200", names), vars));

            // Thinner 80mm wall clamps min(90, 80) = 80 -> -40mm
            vars["Wall Thickness"] = 80.0;
            Assert.Equal(-40.0, ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse("-min(Frame Depth, Wall Thickness) / 2", names), vars), 6);
        }

        [Fact]
        public void FormulaEngine_TranspilesToLocaleSafeRevitFormulasWithExactUnits()
        {
            var paramNames = new[] { "Width", "Height", "Frame Width", "Frame Depth", "Wall Thickness", "Leg Width" };
            var nameMap = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
            {
                ["Width"] = "Ширина",
                ["Height"] = "Высота",
                ["Wall Thickness"] = "_bm_wall_thick"
            };
            var isLen = new Dictionary<string, bool>(StringComparer.OrdinalIgnoreCase)
            {
                ["Width"] = true,
                ["Height"] = true,
                ["Frame Width"] = true,
                ["Frame Depth"] = true,
                ["Wall Thickness"] = true,
                ["Leg Width"] = true
            };

            // 1. Door handle coordinate: locale-independent bare numeric literals (document units enforced to mm)
            string fHandle = ParametricFormulaEngine.TranspileToRevitFormula(
                ParametricFormulaEngine.Parse("Width / 2 - Frame Width - 120", paramNames),
                nameMap, isLen, expectLength: true, out bool wt1);
            Assert.False(wt1);
            Assert.Contains("Ширина / 2", fHandle);
            Assert.Contains("120", fHandle);
            Assert.DoesNotContain(" mm", fHandle);

            // 2. Casement Window min(Frame Depth, Wall Thickness) -> Revit if(...) + detects Wall Thickness dependency!
            string fWinY = ParametricFormulaEngine.TranspileToRevitFormula(
                ParametricFormulaEngine.Parse("-min(Frame Depth, Wall Thickness) / 2", paramNames),
                nameMap, isLen, expectLength: true, out bool wt2);
            Assert.True(wt2);
            Assert.Contains("if((Frame Depth) < (_bm_wall_thick), Frame Depth, _bm_wall_thick)", fWinY);
            Assert.DoesNotContain("min(", fWinY);
            Assert.DoesNotContain(" mm", fWinY);

            // 3. Bed conditional pillow visibility: `<=` rewritten to Revit-legal `not((...) > (...))`
            string fVisLe = ParametricFormulaEngine.TranspileToRevitFormula(
                ParametricFormulaEngine.Parse("Width <= 1200", paramNames),
                nameMap, isLen, expectLength: false, out bool wt3);
            Assert.False(wt3);
            Assert.Equal("not((Ширина) > (1200))", fVisLe);

            string fVisGt = ParametricFormulaEngine.TranspileToRevitFormula(
                ParametricFormulaEngine.Parse("Width > 1200", paramNames),
                nameMap, isLen, expectLength: false, out _);
            Assert.Equal("(Ширина) > (1200)", fVisGt);

            // 4. Chair leg formula `(Width + 100) / 2 - 50 - Leg Width` -> bare mm literals, no locale-specific unit token
            string fLeg = ParametricFormulaEngine.TranspileToRevitFormula(
                ParametricFormulaEngine.Parse("(Width + 100) / 2 - 50 - Leg Width", paramNames),
                nameMap, isLen, expectLength: true, out _);
            Assert.Contains("100", fLeg);
            Assert.Contains("50", fLeg);
            Assert.DoesNotContain(" mm", fLeg);
        }

        [Fact]
        public void FormulaEngine_DetectsCanonicalTemplateDatums()
        {
            Assert.Equal(ParametricFormulaEngine.CanonicalDatum.Zero, ParametricFormulaEngine.DetectCanonicalDatum("0"));
            Assert.Equal(ParametricFormulaEngine.CanonicalDatum.Zero, ParametricFormulaEngine.DetectCanonicalDatum("-0.0"));
            Assert.Equal(ParametricFormulaEngine.CanonicalDatum.NegHalfWidth, ParametricFormulaEngine.DetectCanonicalDatum("-Width / 2"));
            Assert.Equal(ParametricFormulaEngine.CanonicalDatum.NegHalfWidth, ParametricFormulaEngine.DetectCanonicalDatum("-(Width / 2)"));
            Assert.Equal(ParametricFormulaEngine.CanonicalDatum.PosHalfWidth, ParametricFormulaEngine.DetectCanonicalDatum("Width / 2"));
            Assert.Equal(ParametricFormulaEngine.CanonicalDatum.NegHalfWallThickness, ParametricFormulaEngine.DetectCanonicalDatum("-Wall Thickness / 2"));
            Assert.Equal(ParametricFormulaEngine.CanonicalDatum.PosHalfWallThickness, ParametricFormulaEngine.DetectCanonicalDatum("Wall Thickness / 2"));
            Assert.Equal(ParametricFormulaEngine.CanonicalDatum.None, ParametricFormulaEngine.DetectCanonicalDatum("-Width / 2 + Frame Width"));
        }

        [Fact]
        public void BimBuilder_PlanFamilyResolutionTier_PrefersTier2WhenParametricPresent()
        {
            var parametricDef = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["key"] = "bimcraft:p/Single_Door",
                ["resolve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["policy"] = new List<object> { "library", "parametric", "baked" }
                },
                ["parametric"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["forms"] = new List<object>
                    {
                        new Dictionary<string, object>(StringComparer.Ordinal) { ["id"] = "form_0", ["kind"] = "box_extrusion" }
                    }
                }
            };

            Assert.Equal("library_loaded", BimBuilder.PlanFamilyResolutionTier(parametricDef, loadedInDoc: true, libraryFileExists: true, hasCachedRfa: false));
            Assert.Equal("library_file", BimBuilder.PlanFamilyResolutionTier(parametricDef, loadedInDoc: false, libraryFileExists: true, hasCachedRfa: false));
            Assert.Equal("cached_rfa", BimBuilder.PlanFamilyResolutionTier(parametricDef, loadedInDoc: false, libraryFileExists: false, hasCachedRfa: true));
            Assert.Equal("compile_tier2", BimBuilder.PlanFamilyResolutionTier(parametricDef, loadedInDoc: false, libraryFileExists: false, hasCachedRfa: false));

            // Hash changes when parametric spec changes
            string h1 = BimBuilder.ComputeFamilyDefinitionHash(parametricDef);
            var modDef = JsonCodec.DeserializeObject(JsonCodec.Serialize(parametricDef));
            ((Dictionary<string, object>)((List<object>)((Dictionary<string, object>)modDef["parametric"])["forms"])[0])["x0"] = "-Width / 2";
            string h2 = BimBuilder.ComputeFamilyDefinitionHash(modDef);
            Assert.NotEqual(h1, h2);
        }

        [Fact]
        public void Arc107_PolygonExtrusion_EvaluatesPlanesBoundsAndExpectedSpan()
        {
            var vars = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase)
            {
                ["H"] = 1000.0
            };

            // YZ triangle: u=0..100 (Y), v=0..1000 (Z), w=0..300 (X)
            var yzForm = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["id"] = "form_yz",
                ["kind"] = "polygon_extrusion",
                ["plane"] = "yz",
                ["profile"] = new List<object>
                {
                    new List<object> { "0", "0" },
                    new List<object> { "100", "0" },
                    new List<object> { "100", "H" }
                },
                ["from"] = "0",
                ["to"] = "300"
            };
            Assert.True(ParametricFormulaEngine.TryEvaluatePolygonExtrusion(yzForm, vars, out var yz));
            Assert.Equal("yz", yz.Plane);
            Assert.Equal(0.0, yz.MinXMm, 6);
            Assert.Equal(300.0, yz.MaxXMm, 6);
            Assert.Equal(0.0, yz.MinYMm, 6);
            Assert.Equal(100.0, yz.MaxYMm, 6);
            Assert.Equal(0.0, yz.MinZMm, 6);
            Assert.Equal(1000.0, yz.MaxZMm, 6);

            // XZ triangle: normal -Y, from=0..to=331 -> Y in [-331, 0], X in [0, 200], Z in [0, 500]
            var xzForm = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["id"] = "form_xz",
                ["kind"] = "polygon_extrusion",
                ["plane"] = "xz",
                ["profile"] = new List<object>
                {
                    new List<object> { 0.0, 0.0 },
                    new List<object> { 200.0, 0.0 },
                    new List<object> { 200.0, 500.0 }
                },
                ["from"] = 0.0,
                ["to"] = 331.0
            };
            Assert.True(ParametricFormulaEngine.TryEvaluatePolygonExtrusion(xzForm, vars, out var xz));
            Assert.Equal(0.0, xz.MinXMm, 6);
            Assert.Equal(200.0, xz.MaxXMm, 6);
            Assert.Equal(-331.0, xz.MinYMm, 6);
            Assert.Equal(0.0, xz.MaxYMm, 6);
            Assert.Equal(0.0, xz.MinZMm, 6);
            Assert.Equal(500.0, xz.MaxZMm, 6);

            // Legacy polygon_extrusion without profile gracefully returns false (triggers fallback_mesh path)
            var legacyForm = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["id"] = "form_legacy",
                ["kind"] = "polygon_extrusion"
            };
            Assert.False(ParametricFormulaEngine.TryEvaluatePolygonExtrusion(legacyForm, vars, out _));

            // ComputeExpectedFormSpanMm includes polygon_extrusion for Flex Gate
            BimBuilder.ComputeExpectedFormSpanMm(new List<Dictionary<string, object>> { yzForm }, vars, out double? spanX, out double? spanZ);
            Assert.Equal(300.0, spanX);
            Assert.Equal(1000.0, spanZ);
        }
    }
}
