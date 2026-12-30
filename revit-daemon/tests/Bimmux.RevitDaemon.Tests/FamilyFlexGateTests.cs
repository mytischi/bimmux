using System;
using System.Collections.Generic;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless unit tests for ARC-232 (#99): STRICT FLEX GATE solid GenericForm
    /// bounding-box aggregation and X/Y/Z validation across Extrusion, Blend, Sweep,
    /// Revolution, and SweptBlend forms while excluding voids and template forms.
    /// </summary>
    public class FamilyFlexGateTests
    {
        private static Dictionary<string, object> MakeBoxExtrusionForm(
            string id,
            double x0, double x1,
            double y0, double y1,
            double z0, double z1,
            bool isVoid = false)
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["id"] = id,
                ["kind"] = "box_extrusion",
                ["is_void"] = isVoid,
                ["x0"] = x0,
                ["x1"] = x1,
                ["y0"] = y0,
                ["y1"] = y1,
                ["z0"] = z0,
                ["z1"] = z1
            };
        }

        private static Dictionary<string, object> MakeRectBlendForm(
            string id,
            double botHalfX, double botHalfY,
            double topHalfX, double topHalfY,
            double fromZ, double toZ,
            bool isVoid = false)
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["id"] = id,
                ["kind"] = "blend",
                ["plane"] = "xy",
                ["is_void"] = isVoid,
                ["from"] = fromZ,
                ["to"] = toZ,
                ["bottom_profile"] = new List<object>
                {
                    new List<object> { -botHalfX, -botHalfY },
                    new List<object> {  botHalfX, -botHalfY },
                    new List<object> {  botHalfX,  botHalfY },
                    new List<object> { -botHalfX,  botHalfY }
                },
                ["top_profile"] = new List<object>
                {
                    new List<object> { -topHalfX, -topHalfY },
                    new List<object> {  topHalfX, -topHalfY },
                    new List<object> {  topHalfX,  topHalfY },
                    new List<object> { -topHalfX,  topHalfY }
                }
            };
        }

        [Fact]
        public void FlexGate_ThreeExtrusionsAndTopBlend_PassesWithFullZSpan()
        {
            var vars = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase);

            // 3 extrusions covering Z = 0..110 mm + 1 blend on top covering Z = 110..230 mm
            var formDefs = new List<Dictionary<string, object>>
            {
                MakeBoxExtrusionForm("base_0", -150, 150, -100, 100, 0, 40),
                MakeBoxExtrusionForm("mid_1",  -140, 140,  -90,  90, 40, 80),
                MakeBoxExtrusionForm("neck_2", -120, 120,  -80,  80, 80, 110),
                MakeRectBlendForm("cap_blend", 120, 80, 60, 40, 110, 230)
            };

            BimBuilder.ComputeExpectedFormSpanMm(formDefs, vars, out double? expX, out double? expY, out double? expZ);
            Assert.Equal(300.0, expX);
            Assert.Equal(200.0, expY);
            Assert.Equal(230.0, expZ);

            var measuredForms = new List<BimBuilder.MeasuredFormBboxRecord>
            {
                BimBuilder.MeasuredFormBboxRecord.FromMm(101, "Extrusion", isSolid: true, -150, 150, -100, 100,   0,  40),
                BimBuilder.MeasuredFormBboxRecord.FromMm(102, "Extrusion", isSolid: true, -140, 140,  -90,  90,  40,  80),
                BimBuilder.MeasuredFormBboxRecord.FromMm(103, "Extrusion", isSolid: true, -120, 120,  -80,  80,  80, 110),
                BimBuilder.MeasuredFormBboxRecord.FromMm(104, "Blend",     isSolid: true, -120, 120,  -80,  80, 110, 230)
            };

            var res = BimBuilder.EvaluateFlexGateBbox(
                "Type_A",
                compiledParametricForms: 4,
                measuredForms,
                expX, expY, expZ,
                flexToleranceMm: 5.0);

            Assert.True(res.Passed, res.FailureReason);
            Assert.Null(res.FailureReason);
            Assert.Equal(4, res.SolidCount);
            Assert.Equal(300.0, res.ActualSpanXMm, 2);
            Assert.Equal(200.0, res.ActualSpanYMm, 2);
            Assert.Equal(230.0, res.ActualSpanZMm, 2);
        }

        [Fact]
        public void FlexGate_WidestXOrYFormIsBlendSweepRevolveOrSweptBlend_AllAxesPass()
        {
            var vars = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase);

            // 1. Blend is widest in X (600 mm) and Y (400 mm) over a narrower Extrusion base (200x150 mm)
            var blendWideDefs = new List<Dictionary<string, object>>
            {
                MakeBoxExtrusionForm("stem", -100, 100, -75, 75, 0, 100),
                MakeRectBlendForm("flared_top", 100, 75, 300, 200, 100, 260)
            };
            BimBuilder.ComputeExpectedFormSpanMm(blendWideDefs, vars, out double? bExpX, out double? bExpY, out double? bExpZ);
            Assert.Equal(600.0, bExpX);
            Assert.Equal(400.0, bExpY);
            Assert.Equal(260.0, bExpZ);

            var blendMeasured = new List<BimBuilder.MeasuredFormBboxRecord>
            {
                BimBuilder.MeasuredFormBboxRecord.FromMm(1, "Extrusion", isSolid: true, -100, 100,  -75,  75,   0, 100),
                BimBuilder.MeasuredFormBboxRecord.FromMm(2, "Blend",     isSolid: true, -300, 300, -200, 200, 100, 260)
            };
            var blendRes = BimBuilder.EvaluateFlexGateBbox("Type_Blend", 2, blendMeasured, bExpX, bExpY, bExpZ, 5.0);
            Assert.True(blendRes.Passed, blendRes.FailureReason);
            Assert.Equal(600.0, blendRes.ActualSpanXMm, 2);
            Assert.Equal(400.0, blendRes.ActualSpanYMm, 2);
            Assert.Equal(260.0, blendRes.ActualSpanZMm, 2);

            // 2. Sweep is widest in X (800 mm) and Y (320 mm)
            var sweepWideDefs = new List<Dictionary<string, object>>
            {
                MakeBoxExtrusionForm("mount", -100, 100, -60, 60, 0, 80),
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["id"] = "rim_sweep",
                    ["kind"] = "sweep",
                    ["path"] = new List<object>
                    {
                        new List<object> { -380.0, -140.0, 80.0 },
                        new List<object> {  380.0, -140.0, 80.0 },
                        new List<object> {  380.0,  140.0, 80.0 },
                        new List<object> { -380.0,  140.0, 80.0 }
                    },
                    ["profile"] = new List<object>
                    {
                        new List<object> { -20.0,  0.0 },
                        new List<object> {  20.0,  0.0 },
                        new List<object> {  20.0, 40.0 },
                        new List<object> { -20.0, 40.0 }
                    }
                }
            };
            BimBuilder.ComputeExpectedFormSpanMm(sweepWideDefs, vars, out double? sExpX, out double? sExpY, out double? sExpZ);
            Assert.Equal(800.0, sExpX);
            Assert.Equal(320.0, sExpY);
            Assert.Equal(120.0, sExpZ);

            var sweepMeasured = new List<BimBuilder.MeasuredFormBboxRecord>
            {
                BimBuilder.MeasuredFormBboxRecord.FromMm(10, "Extrusion", isSolid: true, -100, 100,  -60,  60,  0,  80),
                BimBuilder.MeasuredFormBboxRecord.FromMm(11, "Sweep",     isSolid: true, -400, 400, -160, 160, 80, 120)
            };
            var sweepRes = BimBuilder.EvaluateFlexGateBbox("Type_Sweep", 2, sweepMeasured, sExpX, sExpY, sExpZ, 5.0);
            Assert.True(sweepRes.Passed, sweepRes.FailureReason);
            Assert.Equal(800.0, sweepRes.ActualSpanXMm, 2);
            Assert.Equal(320.0, sweepRes.ActualSpanYMm, 2);
            Assert.Equal(120.0, sweepRes.ActualSpanZMm, 2);

            // 3. Revolve (Revolution) is widest in X and Y (diameter 500 mm)
            var revolveWideDefs = new List<Dictionary<string, object>>
            {
                MakeBoxExtrusionForm("plinth", -80, 80, -80, 80, 0, 50),
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["id"] = "bowl_revolve",
                    ["kind"] = "revolve",
                    ["plane"] = "xz",
                    ["profile"] = new List<object>
                    {
                        new List<object> {  40.0,  50.0 },
                        new List<object> { 250.0, 180.0 },
                        new List<object> { 220.0, 180.0 },
                        new List<object> {  40.0,  70.0 }
                    }
                }
            };
            BimBuilder.ComputeExpectedFormSpanMm(revolveWideDefs, vars, out double? rExpX, out double? rExpY, out double? rExpZ);
            Assert.Equal(500.0, rExpX);
            Assert.Equal(500.0, rExpY);
            Assert.Equal(180.0, rExpZ);

            var revolveMeasured = new List<BimBuilder.MeasuredFormBboxRecord>
            {
                BimBuilder.MeasuredFormBboxRecord.FromMm(20, "Extrusion",  isSolid: true,  -80,  80,  -80,  80,  0,  50),
                BimBuilder.MeasuredFormBboxRecord.FromMm(21, "Revolution", isSolid: true, -250, 250, -250, 250, 50, 180)
            };
            var revRes = BimBuilder.EvaluateFlexGateBbox("Type_Revolve", 2, revolveMeasured, rExpX, rExpY, rExpZ, 5.0);
            Assert.True(revRes.Passed, revRes.FailureReason);
            Assert.Equal(500.0, revRes.ActualSpanXMm, 2);
            Assert.Equal(500.0, revRes.ActualSpanYMm, 2);
            Assert.Equal(180.0, revRes.ActualSpanZMm, 2);

            // 4. SweptBlend is widest and tallest
            var sweptBlendDefs = new List<Dictionary<string, object>>
            {
                MakeBoxExtrusionForm("base", -50, 50, -50, 50, 0, 40),
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["id"] = "tapered_arm",
                    ["kind"] = "swept_blend",
                    ["path"] = new List<object>
                    {
                        new List<object> { 0.0, 0.0,  40.0 },
                        new List<object> { 0.0, 0.0, 240.0 }
                    },
                    ["bottom_profile"] = new List<object>
                    {
                        new List<object> { -60.0, -40.0 },
                        new List<object> {  60.0, -40.0 },
                        new List<object> {  60.0,  40.0 },
                        new List<object> { -60.0,  40.0 }
                    },
                    ["top_profile"] = new List<object>
                    {
                        new List<object> { -180.0, -120.0 },
                        new List<object> {  180.0, -120.0 },
                        new List<object> {  180.0,  120.0 },
                        new List<object> { -180.0,  120.0 }
                    }
                }
            };
            BimBuilder.ComputeExpectedFormSpanMm(sweptBlendDefs, vars, out double? sbExpX, out double? sbExpY, out double? sbExpZ);
            Assert.Equal(360.0, sbExpX);
            Assert.Equal(240.0, sbExpY);
            Assert.Equal(240.0, sbExpZ);

            var sweptBlendMeasured = new List<BimBuilder.MeasuredFormBboxRecord>
            {
                BimBuilder.MeasuredFormBboxRecord.FromMm(30, "Extrusion",  isSolid: true,  -50,  50,  -50,  50,  0,  40),
                BimBuilder.MeasuredFormBboxRecord.FromMm(31, "SweptBlend", isSolid: true, -180, 180, -120, 120, 40, 240)
            };
            var sbRes = BimBuilder.EvaluateFlexGateBbox("Type_SweptBlend", 2, sweptBlendMeasured, sbExpX, sbExpY, sbExpZ, 5.0);
            Assert.True(sbRes.Passed, sbRes.FailureReason);
            Assert.Equal(360.0, sbRes.ActualSpanXMm, 2);
            Assert.Equal(240.0, sbRes.ActualSpanYMm, 2);
            Assert.Equal(240.0, sbRes.ActualSpanZMm, 2);
        }

        [Fact]
        public void FlexGate_VoidGenericFormOutsideSolidBounds_ExcludedFromExpectedAndActualBbox()
        {
            var vars = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase);

            var formDefs = new List<Dictionary<string, object>>
            {
                MakeBoxExtrusionForm("solid_base",  -200, 200, -150, 150,   0, 150),
                MakeRectBlendForm("solid_crown",     150, 100,  100,  80, 150, 260),
                MakeBoxExtrusionForm("void_cutter", -600, 600, -500, 500, -100, 600, isVoid: true),
                MakeRectBlendForm("void_blend",      500, 400,  450, 350, -50, 550, isVoid: true)
            };

            BimBuilder.ComputeExpectedFormSpanMm(formDefs, vars, out double? expX, out double? expY, out double? expZ);
            Assert.Equal(400.0, expX);
            Assert.Equal(300.0, expY);
            Assert.Equal(260.0, expZ);

            var measuredForms = new List<BimBuilder.MeasuredFormBboxRecord>
            {
                BimBuilder.MeasuredFormBboxRecord.FromMm(1, "Extrusion", isSolid: true,  -200,  200, -150,  150,    0,  150),
                BimBuilder.MeasuredFormBboxRecord.FromMm(2, "Blend",     isSolid: true,  -150,  150, -100,  100,  150,  260),
                BimBuilder.MeasuredFormBboxRecord.FromMm(3, "Extrusion", isSolid: false, -600,  600, -500,  500, -100,  600),
                BimBuilder.MeasuredFormBboxRecord.FromMm(4, "Blend",     isSolid: false, -500,  500, -400,  400,  -50,  550),
                BimBuilder.MeasuredFormBboxRecord.FromMm(5, "Extrusion", isSolid: true, -2000, 2000, -2000, 2000, -500, 1000, isTemplate: true)
            };

            var res = BimBuilder.EvaluateFlexGateBbox(
                "Type_VoidCut",
                compiledParametricForms: 2,
                measuredForms,
                expX, expY, expZ,
                flexToleranceMm: 5.0);

            Assert.True(res.Passed, res.FailureReason);
            Assert.Equal(2, res.SolidCount);
            Assert.Equal(400.0, res.ActualSpanXMm, 2);
            Assert.Equal(300.0, res.ActualSpanYMm, 2);
            Assert.Equal(260.0, res.ActualSpanZMm, 2);
        }

        [Fact]
        public void FlexGate_GenuineZMismatchWhenTopFormFailedToBuild_StillFails()
        {
            var vars = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase);

            // Expected family has extrusions 0..110 mm + top blend 110..230 mm => expected Z = 230 mm
            var formDefs = new List<Dictionary<string, object>>
            {
                MakeBoxExtrusionForm("base_0", -150, 150, -100, 100,  0,  40),
                MakeBoxExtrusionForm("mid_1",  -140, 140,  -90,  90, 40,  80),
                MakeBoxExtrusionForm("neck_2", -120, 120,  -80,  80, 80, 110),
                MakeRectBlendForm("cap_blend",  120,  80,   60,  40, 110, 230)
            };
            BimBuilder.ComputeExpectedFormSpanMm(formDefs, vars, out double? expX, out double? expY, out double? expZ);
            Assert.Equal(230.0, expZ);

            // Actual family only contains the 3 extrusions (0..110 mm) because top blend failed to build
            var actualMissingBlend = new List<BimBuilder.MeasuredFormBboxRecord>
            {
                BimBuilder.MeasuredFormBboxRecord.FromMm(101, "Extrusion", isSolid: true, -150, 150, -100, 100,  0,  40),
                BimBuilder.MeasuredFormBboxRecord.FromMm(102, "Extrusion", isSolid: true, -140, 140,  -90,  90, 40,  80),
                BimBuilder.MeasuredFormBboxRecord.FromMm(103, "Extrusion", isSolid: true, -120, 120,  -80,  80, 80, 110)
            };

            var res = BimBuilder.EvaluateFlexGateBbox(
                "Type_Broken",
                compiledParametricForms: 3,
                actualMissingBlend,
                expX, expY, expZ,
                flexToleranceMm: 5.0);

            Assert.False(res.Passed);
            Assert.Equal(110.0, res.ActualSpanZMm, 2);
            Assert.Equal("flex_bbox_z_mismatch:Type_Broken:actual=110,expected=230.0", res.FailureReason);
        }

        [Fact]
        public void FlexGate_GenuineXAndYMismatchesAndNullBboxHandling()
        {
            var solids = new List<BimBuilder.MeasuredFormBboxRecord>
            {
                BimBuilder.MeasuredFormBboxRecord.FromMm(1, "Extrusion", isSolid: true, -100, 100, -50, 50, 0, 200),
                new BimBuilder.MeasuredFormBboxRecord(2, "Blend", isSolid: true, isTemplate: false, hasBoundingBox: false, 0, 0, 0, 0, 0, 0)
            };

            // X mismatch (actual 200 vs expected 300)
            var xFail = BimBuilder.EvaluateFlexGateBbox("Type_X", 2, solids, 300.0, 100.0, 200.0, 5.0);
            Assert.False(xFail.Passed);
            Assert.Equal("flex_bbox_x_mismatch:Type_X:actual=200,expected=300.0", xFail.FailureReason);

            // Y mismatch (actual 100 vs expected 180)
            var yFail = BimBuilder.EvaluateFlexGateBbox("Type_Y", 2, solids, 200.0, 180.0, 200.0, 5.0);
            Assert.False(yFail.Passed);
            Assert.Equal("flex_bbox_y_mismatch:Type_Y:actual=100,expected=180.0", yFail.FailureReason);

            // Within tolerance passes cleanly (ignoring the null-bbox record safely without overflow)
            var ok = BimBuilder.EvaluateFlexGateBbox("Type_Tol", 2, solids, 204.0, 96.0, 203.0, 5.0);
            Assert.True(ok.Passed, ok.FailureReason);
            Assert.Equal(2, ok.SolidCount);
            Assert.Equal(200.0, ok.ActualSpanXMm, 2);
            Assert.Equal(100.0, ok.ActualSpanYMm, 2);
            Assert.Equal(200.0, ok.ActualSpanZMm, 2);
        }
    }
}
