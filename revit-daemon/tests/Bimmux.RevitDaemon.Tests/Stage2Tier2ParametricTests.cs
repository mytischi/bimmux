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

        private static Dictionary<string, object> MakeBoxMeshMm(double x0, double y0, double z0, double x1, double y1, double z1)
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["vertices"] = new List<object>
                {
                    new List<object> { x0, y0, z0 },
                    new List<object> { x1, y0, z0 },
                    new List<object> { x1, y1, z0 },
                    new List<object> { x0, y1, z0 },
                    new List<object> { x0, y0, z1 },
                    new List<object> { x1, y0, z1 },
                    new List<object> { x1, y1, z1 },
                    new List<object> { x0, y1, z1 }
                },
                ["faces"] = new List<object>
                {
                    new List<object> { 0, 2, 1 }, new List<object> { 0, 3, 2 },
                    new List<object> { 4, 5, 6 }, new List<object> { 4, 6, 7 },
                    new List<object> { 0, 1, 5 }, new List<object> { 0, 5, 4 },
                    new List<object> { 1, 2, 6 }, new List<object> { 1, 6, 5 },
                    new List<object> { 2, 3, 7 }, new List<object> { 2, 7, 6 },
                    new List<object> { 3, 0, 4 }, new List<object> { 3, 4, 7 }
                }
            };
        }

        [Fact]
        public void Arc134_GeomCombinationVolumeCountedOnce_MemberFormsNotDoubleCounted_NestedHandled()
        {
            const double m3ToCuFt = 1.0 / 0.028316846592;

            // Real ARC-134 case: solid 1 (cut by void -> GeomCombination 0.4694 m3) + standalone solid 2 (0.2637 m3) = 0.7331 m3
            // Member GenericForm 10 has 0 volume in Revit once combined, and must NOT be double-counted even if it reported volume.
            var combos = new List<BimBuilder.MeasuredCombinationRecord>
            {
                new BimBuilder.MeasuredCombinationRecord
                {
                    Id = 100,
                    VolumeFt3 = 0.4694 * m3ToCuFt,
                    HasMaterial = true,
                    MemberIds = new List<long> { 10, 11 }
                }
            };
            var forms = new List<BimBuilder.MeasuredFormRecord>
            {
                new BimBuilder.MeasuredFormRecord { Id = 10, IsSolid = true, VolumeFt3 = 0.0, HasMaterial = true },
                new BimBuilder.MeasuredFormRecord { Id = 11, IsSolid = false, VolumeFt3 = 0.0, HasMaterial = false },
                new BimBuilder.MeasuredFormRecord { Id = 12, IsSolid = true, VolumeFt3 = 0.2637 * m3ToCuFt, HasMaterial = true }
            };

            var (solidCount, volM3, matCount) = BimBuilder.AggregateFamilySolidsAndMaterials(combos, forms, new List<BimBuilder.MeasuredFormRecord>());
            Assert.Equal(2, solidCount);
            Assert.Equal(0.7331, volM3, 4);
            Assert.Equal(2, matCount);

            var (isEmpty, warns) = BimBuilder.EvaluateCompiledFamilyAudit(
                "fam/cut_panel",
                expectedSolidForms: 2,
                actualSolidCount: solidCount,
                expectedVolumeM3: 0.7331,
                actualVolumeM3: volM3,
                expectedMaterializedForms: 2,
                actualMaterializedSolids: matCount,
                compiledNested: 0,
                compiledConnectors: 0);
            Assert.False(isEmpty);
            Assert.Empty(warns);

            // Nested GeomCombination: outer combo 200 wraps inner combo 100 (and void 13).
            // Only outer combo 200's volume (0.40 m3) should be counted, never inner 100 or member 10!
            var nestedCombos = new List<BimBuilder.MeasuredCombinationRecord>
            {
                new BimBuilder.MeasuredCombinationRecord { Id = 100, VolumeFt3 = 0.4694 * m3ToCuFt, HasMaterial = true, MemberIds = new List<long> { 10, 11 } },
                new BimBuilder.MeasuredCombinationRecord { Id = 200, VolumeFt3 = 0.4000 * m3ToCuFt, HasMaterial = true, MemberIds = new List<long> { 100, 13 } }
            };
            var formsNested = new List<BimBuilder.MeasuredFormRecord>
            {
                new BimBuilder.MeasuredFormRecord { Id = 10, IsSolid = true, VolumeFt3 = 0.5 * m3ToCuFt, HasMaterial = true },
                new BimBuilder.MeasuredFormRecord { Id = 11, IsSolid = false, VolumeFt3 = 0.0, HasMaterial = false },
                new BimBuilder.MeasuredFormRecord { Id = 13, IsSolid = false, VolumeFt3 = 0.0, HasMaterial = false }
            };

            var (nCount, nVol, nMat) = BimBuilder.AggregateFamilySolidsAndMaterials(nestedCombos, formsNested, null);
            Assert.Equal(1, nCount);
            Assert.Equal(0.4000, nVol, 4);
            Assert.Equal(1, nMat);
        }

        [Fact]
        public void Arc134_ExpectedVolumeAccountsForVoidCuts_FromBakedOrFallbackMeshes()
        {
            // Solid box: 1000x1000x1000 mm = 1.0 m3; Void box inside: 500x500x1000 mm = 0.25 m3 -> net 0.75 m3
            var solidMesh = MakeBoxMeshMm(0, 0, 0, 1000, 1000, 1000);
            var voidMesh = MakeBoxMeshMm(250, 250, 0, 750, 750, 1000);
            var forms = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["id"] = "s0", ["is_void"] = false, ["fallback_mesh"] = solidMesh },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["id"] = "v0", ["is_void"] = true, ["cuts_form_ids"] = new List<object> { "s0" }, ["fallback_mesh"] = voidMesh }
            };

            // Case 1: Without baked mesh -> subtracts void overlap: 1.0 - 0.25 = 0.75 m3
            var defNoBaked = new Dictionary<string, object>(StringComparer.Ordinal);
            double? expFallback = BimBuilder.ComputeExpectedFamilyVolumeM3(
                defNoBaked, forms, "T1", "T1", firstTypeIsDefault: true,
                expectedSolidForms: 1, expectedVolMeshCount: 1, expectedFallbackVolM3: 1.0);
            Assert.NotNull(expFallback);
            Assert.Equal(0.75, expFallback.Value, 4);

            // Case 2: With baked net mesh (e.g. 0.7331 m3 exact CSG result) -> prefers baked net volume!
            var bakedNetMesh = MakeBoxMeshMm(0, 0, 0, 1000, 1000, 733.1);
            var defWithBaked = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["baked"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["T1"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["mesh"] = bakedNetMesh }
                }
            };
            double? expBaked = BimBuilder.ComputeExpectedFamilyVolumeM3(
                defWithBaked, forms, "T1", "T1", firstTypeIsDefault: true,
                expectedSolidForms: 1, expectedVolMeshCount: 1, expectedFallbackVolM3: 1.0);
            Assert.NotNull(expBaked);
            Assert.Equal(0.7331, expBaked.Value, 4);
        }

        [Fact]
        public void Arc213_SymbolicCurves2D_SplitsCircleAndFullArcIntoTwo180DegArcs()
        {
            var vars = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase)
            {
                ["Width"] = 1200.0,
                ["Offset"] = 100.0
            };
            var names = new List<string>(vars.Keys);

            // Parametric circle: center (100, 0), radius Width / 4 = 300 mm -> 2 continuous 180-deg arcs
            var circleSym = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "circle",
                ["cx"] = "Offset",
                ["cy"] = "0",
                ["radius"] = "Width / 4"
            };
            Assert.True(ParametricFormulaEngine.TryPlanSymbolicCurves2D(circleSym, names, vars, out var circleArcs, out string err1), err1);
            Assert.Equal(2, circleArcs.Count);
            Assert.All(circleArcs, c => Assert.Equal("arc", c.Kind));

            // Top semicircle: (400, 0) -> mid (100, 300) -> (-200, 0)
            Assert.Equal(400.0, circleArcs[0].StartX, 6);
            Assert.Equal(0.0, circleArcs[0].StartY, 6);
            Assert.Equal(100.0, circleArcs[0].MidX, 6);
            Assert.Equal(300.0, circleArcs[0].MidY, 6);
            Assert.Equal(-200.0, circleArcs[0].EndX, 6);
            Assert.Equal(0.0, circleArcs[0].EndY, 6);

            // Bottom semicircle: (-200, 0) -> mid (100, -300) -> (400, 0)
            Assert.Equal(-200.0, circleArcs[1].StartX, 6);
            Assert.Equal(0.0, circleArcs[1].StartY, 6);
            Assert.Equal(100.0, circleArcs[1].MidX, 6);
            Assert.Equal(-300.0, circleArcs[1].MidY, 6);
            Assert.Equal(400.0, circleArcs[1].EndX, 6);
            Assert.Equal(0.0, circleArcs[1].EndY, 6);

            // Full 360-deg arc also auto-splits into two 180-deg arcs
            var fullArcSym = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "arc",
                ["center"] = new List<object> { 50.0, -25.0 },
                ["radius"] = 200.0,
                ["start_deg"] = 0.0,
                ["end_deg"] = 360.0
            };
            Assert.True(ParametricFormulaEngine.TryPlanSymbolicCurves2D(fullArcSym, null, null, out var fullArcs, out string err2), err2);
            Assert.Equal(2, fullArcs.Count);
            Assert.Equal(250.0, fullArcs[0].StartX, 6);
            Assert.Equal(-150.0, fullArcs[0].EndX, 6);
            Assert.Equal(-150.0, fullArcs[1].StartX, 6);
            Assert.Equal(250.0, fullArcs[1].EndX, 6);
        }

        [Fact]
        public void Arc213_SymbolicCurves2D_PlansDotWithExplicitAndDefaultRadius()
        {
            var vars = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase)
            {
                ["Width"] = 1000.0
            };
            var names = new List<string>(vars.Keys);

            // Parametric dot with explicit radius
            var explicitDot = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "dot",
                ["x"] = "Width / 4",
                ["y"] = "-50",
                ["radius"] = "25"
            };
            Assert.True(ParametricFormulaEngine.TryPlanSymbolicCurves2D(explicitDot, names, vars, out var dotArcs, out string err1), err1);
            Assert.Equal(2, dotArcs.Count);
            Assert.Equal(275.0, dotArcs[0].StartX, 6);
            Assert.Equal(-50.0, dotArcs[0].StartY, 6);
            Assert.Equal(250.0, dotArcs[0].MidX, 6);
            Assert.Equal(-25.0, dotArcs[0].MidY, 6);
            Assert.Equal(225.0, dotArcs[0].EndX, 6);

            // Static dot using `at` with omitted radius -> falls back to DefaultDotSymbolRadiusMm (15 mm)
            var defaultDot = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "dot",
                ["at"] = new List<object> { 100.0, 200.0 }
            };
            Assert.True(ParametricFormulaEngine.TryPlanSymbolicCurves2D(defaultDot, null, null, out var defArcs, out string err2), err2);
            Assert.Equal(2, defArcs.Count);
            Assert.Equal(100.0 + ParametricFormulaEngine.DefaultDotSymbolRadiusMm, defArcs[0].StartX, 6);
            Assert.Equal(200.0 + ParametricFormulaEngine.DefaultDotSymbolRadiusMm, defArcs[0].MidY, 6);
            Assert.Equal(100.0 - ParametricFormulaEngine.DefaultDotSymbolRadiusMm, defArcs[0].EndX, 6);
        }

        [Fact]
        public void Arc213_SymbolVisibility_MapsDirectYesNoParamsFormulasAndStaticBooleans()
        {
            var knownParams = new[] { "Width", "Show Swing", "Show Marker" };

            // 1. Omitted or true -> always visible, no IS_VISIBLE_PARAM control needed
            var vNone = ParametricFormulaEngine.PlanSymbolVisibility(new Dictionary<string, object> { ["type"] = "line" }, knownParams);
            Assert.False(vNone.HasVisibilityControl);
            Assert.False(vNone.IsStaticallyHidden);

            var vTrue = ParametricFormulaEngine.PlanSymbolVisibility(new Dictionary<string, object> { ["visible"] = true }, knownParams);
            Assert.False(vTrue.HasVisibilityControl);
            Assert.False(vTrue.IsStaticallyHidden);

            // 2. Literal false or "false" -> statically hidden
            var vFalseBool = ParametricFormulaEngine.PlanSymbolVisibility(new Dictionary<string, object> { ["visible"] = false }, knownParams);
            Assert.True(vFalseBool.HasVisibilityControl);
            Assert.True(vFalseBool.IsStaticallyHidden);

            var vFalseStr = ParametricFormulaEngine.PlanSymbolVisibility(new Dictionary<string, object> { ["visible"] = "false" }, knownParams);
            Assert.True(vFalseStr.HasVisibilityControl);
            Assert.True(vFalseStr.IsStaticallyHidden);

            // 3. Direct Yes/No parameter reference (case-insensitive canonicalization)
            var vDirect = ParametricFormulaEngine.PlanSymbolVisibility(new Dictionary<string, object> { ["visible"] = "show swing" }, knownParams);
            Assert.True(vDirect.HasVisibilityControl);
            Assert.False(vDirect.IsStaticallyHidden);
            Assert.Equal("Show Swing", vDirect.DirectParameterName);

            // 4. Comparison expression -> formula-driven helper visibility parameter
            var vCmp = ParametricFormulaEngine.PlanSymbolVisibility(new Dictionary<string, object> { ["visible"] = "Width > 1200" }, knownParams);
            Assert.True(vCmp.HasVisibilityControl);
            Assert.False(vCmp.IsStaticallyHidden);
            Assert.Null(vCmp.DirectParameterName);
            Assert.Equal("Width > 1200", vCmp.FormulaExpression);

            // 5. Negated boolean expression `!Show Marker` / `not(Show Marker)` transpiles cleanly to Revit `not(Show Marker)`
            var vNeg = ParametricFormulaEngine.PlanSymbolVisibility(new Dictionary<string, object> { ["visible"] = "!Show Marker" }, knownParams);
            Assert.True(vNeg.HasVisibilityControl);
            Assert.Null(vNeg.DirectParameterName);
            Assert.Equal("!Show Marker", vNeg.FormulaExpression);

            var nameMap = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase) { ["Show Marker"] = "Show Marker" };
            var isLen = new Dictionary<string, bool>(StringComparer.OrdinalIgnoreCase) { ["Show Marker"] = false };
            string revitNeg = ParametricFormulaEngine.TranspileToRevitFormula(
                ParametricFormulaEngine.Parse(vNeg.FormulaExpression, knownParams),
                nameMap, isLen, expectLength: false, out bool usesWt);
            Assert.False(usesWt);
            Assert.Equal("not(Show Marker)", revitNeg);

            var evalVars = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase) { ["Show Marker"] = 1.0 };
            Assert.False(ParametricFormulaEngine.EvaluateBool(ParametricFormulaEngine.Parse("!Show Marker", knownParams), evalVars));
            Assert.False(ParametricFormulaEngine.EvaluateBool(ParametricFormulaEngine.Parse("not(Show Marker)", knownParams), evalVars));
            evalVars["Show Marker"] = 0.0;
            Assert.True(ParametricFormulaEngine.EvaluateBool(ParametricFormulaEngine.Parse("!Show Marker", knownParams), evalVars));
            Assert.True(ParametricFormulaEngine.EvaluateBool(ParametricFormulaEngine.Parse("not(Show Marker)", knownParams), evalVars));

            // 6. `!Width > 1000` negates the full comparison `!(Width > 1000)` (matching Rust evaluator precedence)
            var widthMap = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase) { ["Width"] = "Width" };
            var widthIsLen = new Dictionary<string, bool>(StringComparer.OrdinalIgnoreCase) { ["Width"] = true };
            var negCmpAst = ParametricFormulaEngine.Parse("!Width > 1000", knownParams);
            string revitNegCmp = ParametricFormulaEngine.TranspileToRevitFormula(negCmpAst, widthMap, widthIsLen, expectLength: false, out _);
            Assert.Equal("not((Width) > (1000))", revitNegCmp);
            Assert.False(ParametricFormulaEngine.EvaluateBool(negCmpAst, new Dictionary<string, double> { ["Width"] = 1200.0 }));
            Assert.True(ParametricFormulaEngine.EvaluateBool(negCmpAst, new Dictionary<string, double> { ["Width"] = 800.0 }));
        }

        [Fact]
        public void Arc213_SymbolicCurves2DFeet_MatchesDocumentUnitsForStaticFallbackAndKeepsParametricInMm()
        {
            const double shortTolFt = 0.00256; // ~0.78 mm (Revit ShortCurveTolerance)
            double expectedSwingFt = 0.9 / 0.3048; // 900 mm == 0.9 m in feet
            double expectedDotRadiusFt = ParametricFormulaEngine.DefaultDotSymbolRadiusMm / 304.8; // 15 mm in feet

            // 1. Static door swing in a meters ("m") document vs millimeters ("mm") document produces identical feet
            var swingLineMeters = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "line",
                ["start"] = new List<object> { -0.45, 0.0 },
                ["end"] = new List<object> { -0.45, 0.9 }
            };
            var swingLineMm = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "line",
                ["start"] = new List<object> { -450.0, 0.0 },
                ["end"] = new List<object> { -450.0, 900.0 }
            };
            Assert.True(ParametricFormulaEngine.TryPlanSymbolicCurves2DFeet(swingLineMeters, isParametricSymbol: false, docUnits: "m", null, null, shortTolFt, out var lineM, out string e1), e1);
            Assert.True(ParametricFormulaEngine.TryPlanSymbolicCurves2DFeet(swingLineMm, isParametricSymbol: false, docUnits: "mm", null, null, shortTolFt, out var lineMm, out string e2), e2);
            Assert.Equal(expectedSwingFt, lineM[0].EndY, 6);
            Assert.Equal(lineMm[0].StartX, lineM[0].StartX, 6);
            Assert.Equal(lineMm[0].EndY, lineM[0].EndY, 6);

            // 2. Static arc (r = 0.9 m) in a meters document is NOT rejected or shrunk to 0.9 mm
            var swingArcMeters = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "arc",
                ["center"] = new List<object> { -0.45, 0.0 },
                ["radius"] = 0.9,
                ["start_deg"] = 0.0,
                ["end_deg"] = 90.0
            };
            Assert.True(ParametricFormulaEngine.TryPlanSymbolicCurves2DFeet(swingArcMeters, isParametricSymbol: false, docUnits: "m", null, null, shortTolFt, out var arcM, out string e3), e3);
            Assert.Single(arcM);
            Assert.Equal(0.45 / 0.3048, arcM[0].StartX, 6);
            Assert.Equal(expectedSwingFt, arcM[0].EndY, 6);

            // 3. Static dot with omitted radius has the exact same physical 15 mm radius in both "m" and "mm" documents
            var dotMeters = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "dot",
                ["at"] = new List<object> { 0.2, 0.1 }
            };
            var dotMm = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "dot",
                ["at"] = new List<object> { 200.0, 100.0 }
            };
            Assert.True(ParametricFormulaEngine.TryPlanSymbolicCurves2DFeet(dotMeters, isParametricSymbol: false, docUnits: "m", null, null, shortTolFt, out var dotM, out string e4), e4);
            Assert.True(ParametricFormulaEngine.TryPlanSymbolicCurves2DFeet(dotMm, isParametricSymbol: false, docUnits: "mm", null, null, shortTolFt, out var dotMmCurves, out string e5), e5);
            Assert.Equal(2, dotM.Count);
            double rDotM = 0.5 * (dotM[0].StartX - dotM[0].EndX);
            double rDotMm = 0.5 * (dotMmCurves[0].StartX - dotMmCurves[0].EndX);
            Assert.Equal(expectedDotRadiusFt, rDotM, 6);
            Assert.Equal(rDotMm, rDotM, 6);

            // 4. Parametric symbols_2d stay in millimeters even when docUnits == "m"
            var varsMm = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase) { ["Width"] = 900.0 };
            var paramSwing = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "arc",
                ["cx"] = "-Width / 2",
                ["cy"] = "0",
                ["radius"] = "Width",
                ["start_deg"] = 0.0,
                ["end_deg"] = 90.0
            };
            Assert.True(ParametricFormulaEngine.TryPlanSymbolicCurves2DFeet(paramSwing, isParametricSymbol: true, docUnits: "m", varsMm.Keys, varsMm, shortTolFt, out var pArc, out string e6), e6);
            Assert.Single(pArc);
            Assert.Equal(expectedSwingFt, pArc[0].EndY, 6);
        }
    }
}
