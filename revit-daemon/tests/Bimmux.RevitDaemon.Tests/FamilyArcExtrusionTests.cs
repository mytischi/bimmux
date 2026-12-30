using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Pure-managed headless unit tests for:
    /// - ARC-237: Exact 2D circular arc &amp; full-circle preservation in Tier-2 family extrusions/blends
    ///   (arc validation, chord/sagitta sanity, full-circle 180-deg splitting, xy/xz/yz plane projection,
    ///   CW + CCW arcs + inner hole loop area/volume &amp; arc segment counts).
    /// - ARC-248: Right-handed vs mirrored hosted door/window hand orientation math.
    /// </summary>
    public class FamilyArcExtrusionTests
    {
        [Fact]
        public void ValidateArcSegment2D_HandlesCcwCwReflexCollinearAndDegenerateCases()
        {
            // 1. CCW 90-deg arc on R=100 centered at (0,0): (100,0) -> (70.7107, 70.7107) -> (0,100)
            double s45 = 100.0 * Math.Sqrt(0.5);
            Assert.True(ParametricFormulaEngine.ValidateArcSegment2D(
                100.0, 0.0, s45, s45, 0.0, 100.0,
                minChordMm: 1.0, minSagittaMm: 0.01,
                out double rCcw, out double sweepCcw, out bool col1, out string err1), err1);
            Assert.False(col1);
            Assert.Equal(100.0, rCcw, 3);
            Assert.Equal(90.0, sweepCcw, 3);

            // 2. CW 180-deg arc on R=50 centered at (100,50): (100,100) -> (150,50) -> (100,0)
            Assert.True(ParametricFormulaEngine.ValidateArcSegment2D(
                100.0, 100.0, 150.0, 50.0, 100.0, 0.0,
                minChordMm: 1.0, minSagittaMm: 0.01,
                out double rCw, out double sweepCw, out bool col2, out string err2), err2);
            Assert.False(col2);
            Assert.Equal(50.0, rCw, 3);
            Assert.Equal(-180.0, sweepCw, 3);

            // 3. CCW reflex 270-deg arc on R=100: (100,0) -> (-100,0) -> (0,-100)
            Assert.True(ParametricFormulaEngine.ValidateArcSegment2D(
                100.0, 0.0, -100.0, 0.0, 0.0, -100.0,
                minChordMm: 1.0, minSagittaMm: 0.01,
                out double rRef, out double sweepRef, out bool col3, out string err3), err3);
            Assert.False(col3);
            Assert.Equal(100.0, rRef, 3);
            Assert.Equal(270.0, sweepRef, 3);

            // 4. Near-collinear micro-sagitta arc cleanly flags isCollinear = true (safe fallback to Line)
            Assert.True(ParametricFormulaEngine.ValidateArcSegment2D(
                0.0, 0.0, 50.0, 0.0001, 100.0, 0.0,
                minChordMm: 1.0, minSagittaMm: 0.01,
                out _, out _, out bool col4, out string err4), err4);
            Assert.True(col4);

            // 5. Coincident endpoints / short chord must fail validation
            Assert.False(ParametricFormulaEngine.ValidateArcSegment2D(
                10.0, 10.0, 10.0, 10.0, 10.0, 10.0,
                minChordMm: 1.0, minSagittaMm: 0.01,
                out _, out _, out _, out string errShort));
            Assert.Contains("chord", errShort, StringComparison.OrdinalIgnoreCase);

            // 6. Midpoint coinciding with endpoint must fail validation
            Assert.False(ParametricFormulaEngine.ValidateArcSegment2D(
                0.0, 0.0, 0.0, 0.0, 100.0, 0.0,
                minChordMm: 1.0, minSagittaMm: 0.01,
                out _, out _, out _, out string errMid));
            Assert.Contains("midpoint", errMid, StringComparison.OrdinalIgnoreCase);
        }

        [Fact]
        public void SplitCircleToTwoArcs2D_ProducesTwoDistinct180DegArcsWithExactArea()
        {
            var arcs = ParametricFormulaEngine.SplitCircleToTwoArcs2D(25.0, -40.0, 120.0);
            Assert.NotNull(arcs);
            Assert.Equal(2, arcs.Count);
            Assert.All(arcs, a =>
            {
                Assert.Equal("arc", a.Kind);
                Assert.Equal(180.0, a.TurnDeg, 6);
                // Distinct endpoints (never coincident for Revit Arc.Create)
                double chord = Math.Sqrt((a.EndU - a.StartU) * (a.EndU - a.StartU) + (a.EndV - a.StartV) * (a.EndV - a.StartV));
                Assert.Equal(240.0, chord, 4);
            });

            // Endpoints chain head-to-tail
            Assert.Equal(arcs[0].EndU, arcs[1].StartU, 6);
            Assert.Equal(arcs[0].EndV, arcs[1].StartV, 6);
            Assert.Equal(arcs[1].EndU, arcs[0].StartU, 6);
            Assert.Equal(arcs[1].EndV, arcs[0].StartV, 6);

            double area = ParametricFormulaEngine.ComputeExactCurveLoopSignedAreaMm2(arcs);
            Assert.Equal(Math.PI * 120.0 * 120.0, area, 2);

            // Degenerate circle radius rejected
            Assert.Null(ParametricFormulaEngine.SplitCircleToTwoArcs2D(0.0, 0.0, 0.05));
            Assert.Null(ParametricFormulaEngine.SplitCircleToTwoArcs2D(0.0, 0.0, -10.0));
        }

        [Fact]
        public void PolygonExtrusion_WithCwAndCcwArcsAndCircularHoleLoop_PreservesArcsAndExactAreaVolume()
        {
            // Synthetic Pilaster_Arc cross-section on XY (extruded 0..2500 mm):
            // Base rectangle [0..400] x [0..200]:
            // - Bottom edge: line (0, 0) -> (400, 0)
            // - Right edge:  CCW +180 deg outward semicircular bulge (400, 0) -> mid (500, 100) -> (400, 200), R = 100
            //                adds +0.5 * pi * 100^2
            // - Top edge:    line (400, 200) -> (0, 200)
            // - Left edge:   CW -180 deg inward semicircular cove (0, 200) -> mid (50, 100) -> (0, 0)?
            //                Wait: left edge goes from (0, 200) down to (0, 0). Chord vector is (0, -200).
            //                Left of chord (interior of rectangle) is +X!
            //                So turn_deg = -180 (CW) bulges RIGHT of chord (-X, outward), while turn_deg = +180 (CCW) bulges LEFT (+X, inward)!
            //                Use smaller R=60 cove on a sub-segment (0, 160) -> (0, 40) with CW/CCW arcs:
            //   - Right edge: (400, 0) -> (400, 200), turn_deg = +180 (CCW outward bulge, R = 100, mid = (500, 100)) -> +0.5 * pi * 100^2
            //   - Top edge:   (400, 200) -> (260, 200) line,
            //                 (260, 200) -> (140, 200) CW arc turn_deg = -180 (mid = (200, 140), inward cove R = 60!) -> -0.5 * pi * 60^2
            //                 (140, 200) -> (0, 200) line
            //   - Left edge:  (0, 200) -> (0, 0) line
            // Inner void_loops: full circle centered at (200, 70), radius = 35 -> subtracts pi * 35^2
            var vars = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase)
            {
                ["Height"] = 2500.0
            };

            var fd = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["id"] = "pilaster_arc_body",
                ["kind"] = "polygon_extrusion",
                ["plane"] = "xy",
                ["from"] = "0",
                ["to"] = "Height",
                ["curves"] = new List<object>
                {
                    new Dictionary<string, object> { ["type"] = "line", ["start"] = new List<object> { 0.0, 0.0 }, ["end"] = new List<object> { 400.0, 0.0 } },
                    new Dictionary<string, object> { ["type"] = "arc", ["start"] = new List<object> { 400.0, 0.0 }, ["mid"] = new List<object> { 500.0, 100.0 }, ["end"] = new List<object> { 400.0, 200.0 }, ["turn_deg"] = 180.0 },
                    new Dictionary<string, object> { ["type"] = "line", ["start"] = new List<object> { 400.0, 200.0 }, ["end"] = new List<object> { 260.0, 200.0 } },
                    new Dictionary<string, object> { ["type"] = "arc", ["start"] = new List<object> { 260.0, 200.0 }, ["mid"] = new List<object> { 200.0, 140.0 }, ["end"] = new List<object> { 140.0, 200.0 }, ["turn_deg"] = -180.0 },
                    new Dictionary<string, object> { ["type"] = "line", ["start"] = new List<object> { 140.0, 200.0 }, ["end"] = new List<object> { 0.0, 200.0 } },
                    new Dictionary<string, object> { ["type"] = "line", ["start"] = new List<object> { 0.0, 200.0 }, ["end"] = new List<object> { 0.0, 0.0 } }
                },
                ["void_loops"] = new List<object>
                {
                    new List<object>
                    {
                        new Dictionary<string, object> { ["type"] = "circle", ["center"] = new List<object> { 200.0, 70.0 }, ["radius"] = 35.0 }
                    }
                }
            };

            Assert.True(ParametricFormulaEngine.TryEvaluatePolygonExtrusion(fd, vars, out var eval));
            Assert.True(eval.HasExactCurves);
            Assert.Equal("xy", eval.Plane);
            Assert.Equal(2, eval.CurveLoops.Count); // 1 outer + 1 inner hole

            var outer = eval.CurveLoops[0];
            var hole = eval.CurveLoops[1];

            // Outer has 6 segments: 4 lines + 2 arcs (1 CCW, 1 CW)
            Assert.Equal(6, outer.Count);
            Assert.Equal(2, outer.Count(c => c.Kind == "arc"));
            Assert.Equal(4, outer.Count(c => c.Kind == "line"));
            Assert.Contains(outer, c => c.Kind == "arc" && c.TurnDeg > 0.0);
            Assert.Contains(outer, c => c.Kind == "arc" && c.TurnDeg < 0.0);

            // Inner hole (full circle) auto-split into 2x 180-deg arcs, oriented CW
            Assert.Equal(2, hole.Count);
            Assert.All(hole, c => Assert.Equal("arc", c.Kind));
            Assert.True(ParametricFormulaEngine.ComputeExactCurveLoopSignedAreaMm2(outer) > 0.0, "outer loop must be CCW");
            Assert.True(ParametricFormulaEngine.ComputeExactCurveLoopSignedAreaMm2(hole) < 0.0, "inner void loop must be CW");

            // Bounding box must reflect the CCW right-edge semicircular bulge up to X = 500 mm
            Assert.Equal(0.0, eval.MinXMm, 2);
            Assert.Equal(500.0, eval.MaxXMm, 2);
            Assert.Equal(0.0, eval.MinYMm, 2);
            Assert.Equal(200.0, eval.MaxYMm, 2);
            Assert.Equal(0.0, eval.MinZMm, 2);
            Assert.Equal(2500.0, eval.MaxZMm, 2);

            // Analytical net cross-section area & extrusion volume:
            // rect (400 * 200) + right semicircle (0.5 * pi * 100^2) - top cove (0.5 * pi * 60^2) - hole (pi * 35^2)
            double expectedAreaMm2 =
                400.0 * 200.0
                + 0.5 * Math.PI * 100.0 * 100.0
                - 0.5 * Math.PI * 60.0 * 60.0
                - Math.PI * 35.0 * 35.0;
            double expectedVolumeMm3 = expectedAreaMm2 * 2500.0;

            Assert.True(ParametricFormulaEngine.TryComputeExtrusionAreaAndVolumeMm(eval, out double netArea, out double volume));
            Assert.Equal(expectedAreaMm2, netArea, 2);
            Assert.Equal(expectedVolumeMm3, volume, 0);
        }

        [Fact]
        public void PolygonExtrusion_FullCircleOnXzAndYzPlanes_ProjectsAndComputesExactVolume()
        {
            var vars = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase)
            {
                ["R"] = 150.0
            };

            // Full circle extruded along XZ plane (e.g. horizontal pipe/pilaster medaillon)
            var xzCircle = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["id"] = "circle_xz",
                ["kind"] = "polygon_extrusion",
                ["plane"] = "xz",
                ["from"] = 0.0,
                ["to"] = 300.0,
                ["curves"] = new List<object>
                {
                    new Dictionary<string, object> { ["type"] = "circle", ["center"] = new List<object> { "0", "200" }, ["radius"] = "R" }
                }
            };

            Assert.True(ParametricFormulaEngine.TryEvaluatePolygonExtrusion(xzCircle, vars, out var evalXz));
            Assert.True(evalXz.HasExactCurves);
            Assert.Single(evalXz.CurveLoops);
            Assert.Equal(2, evalXz.CurveLoops[0].Count);
            Assert.All(evalXz.CurveLoops[0], c => Assert.Equal("arc", c.Kind));

            // XZ mapping: (u, v, w) -> (u, -w, v) => X in [-150, 150], Y in [-300, 0], Z in [50, 350]
            Assert.Equal(-150.0, evalXz.MinXMm, 2);
            Assert.Equal(150.0, evalXz.MaxXMm, 2);
            Assert.Equal(-300.0, evalXz.MinYMm, 2);
            Assert.Equal(0.0, evalXz.MaxYMm, 2);
            Assert.Equal(50.0, evalXz.MinZMm, 2);
            Assert.Equal(350.0, evalXz.MaxZMm, 2);

            Assert.True(ParametricFormulaEngine.TryComputeExtrusionAreaAndVolumeMm(evalXz, out double areaXz, out double volXz));
            Assert.Equal(Math.PI * 150.0 * 150.0, areaXz, 2);
            Assert.Equal(Math.PI * 150.0 * 150.0 * 300.0, volXz, 0);

            // Plane projection sanity across xy / xz / yz (with window sill offset)
            Assert.Equal((100.0, 200.0, 0.0), ParametricFormulaEngine.ProjectExtrusionSketchPoint3DMm("xy", 100.0, 200.0, 900.0));
            Assert.Equal((100.0, 0.0, 1100.0), ParametricFormulaEngine.ProjectExtrusionSketchPoint3DMm("xz", 100.0, 200.0, 900.0));
            Assert.Equal((0.0, 100.0, 1100.0), ParametricFormulaEngine.ProjectExtrusionSketchPoint3DMm("yz", 100.0, 200.0, 900.0));

            Assert.Equal((100.0, 200.0, 950.0), ParametricFormulaEngine.ProjectBlendSketchPoint3DMm("xy", 100.0, 200.0, 50.0, 900.0));
            Assert.Equal((100.0, -50.0, 1100.0), ParametricFormulaEngine.ProjectBlendSketchPoint3DMm("xz", 100.0, 200.0, 50.0, 900.0));
            Assert.Equal((50.0, 100.0, 1100.0), ParametricFormulaEngine.ProjectBlendSketchPoint3DMm("yz", 100.0, 200.0, 50.0, 900.0));
        }

        [Fact]
        public void Blend_MidPointOnlyArcs_ValidateAndComputeExactSweep()
        {
            var vars = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase);
            var blendMidFd = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["id"] = "blend_mid_arcs",
                ["kind"] = "blend",
                ["plane"] = "xy",
                ["from"] = 0.0,
                ["to"] = 400.0,
                ["bottom_curves"] = new List<object>
                {
                    new Dictionary<string, object> { ["type"] = "arc", ["start"] = new List<object> { 100.0, 0.0 }, ["mid"] = new List<object> { 0.0, 100.0 }, ["end"] = new List<object> { -100.0, 0.0 } },
                    new Dictionary<string, object> { ["type"] = "arc", ["start"] = new List<object> { -100.0, 0.0 }, ["mid"] = new List<object> { 0.0, -100.0 }, ["end"] = new List<object> { 100.0, 0.0 } }
                },
                ["top_curves"] = new List<object>
                {
                    new Dictionary<string, object> { ["type"] = "arc", ["start"] = new List<object> { 60.0, 0.0 }, ["mid"] = new List<object> { 0.0, 60.0 }, ["end"] = new List<object> { -60.0, 0.0 } },
                    new Dictionary<string, object> { ["type"] = "arc", ["start"] = new List<object> { -60.0, 0.0 }, ["mid"] = new List<object> { 0.0, -60.0 }, ["end"] = new List<object> { 60.0, 0.0 } }
                }
            };

            Assert.True(ParametricFormulaEngine.TryEvaluateBlend(blendMidFd, vars, out var eb, out string err), err);
            Assert.Equal(2, eb.BottomCurves.Count);
            Assert.Equal(2, eb.TopCurves.Count);
            Assert.All(eb.BottomCurves, c =>
            {
                Assert.Equal("arc", c.Kind);
                Assert.Equal(180.0, c.TurnDeg, 3);
            });
            Assert.Equal(Math.PI * 100.0 * 100.0, ParametricFormulaEngine.ComputeExactCurveLoopSignedAreaMm2(eb.BottomCurves), 2);
            Assert.Equal(Math.PI * 60.0 * 60.0, ParametricFormulaEngine.ComputeExactCurveLoopSignedAreaMm2(eb.TopCurves), 2);
        }

        [Fact]
        public void HostedDoorWindow_HandVectorIsRightHandedWhenUnmirroredAndLeftHandedWhenMirrored()
        {
            double invSqrt2 = Math.Sqrt(0.5);
            var facings = new (double Fx, double Fy)[]
            {
                (0.0, 1.0),          // South wall (+X tangent, +Y exterior)
                (0.0, -1.0),         // North wall (-X tangent, -Y exterior)
                (-1.0, 0.0),         // East wall (+Y tangent, -X exterior)
                (1.0, 0.0),          // West wall (-Y tangent, +X exterior)
                (-invSqrt2, invSqrt2) // 45-deg diagonal wall
            };

            foreach (var (fx, fy) in facings)
            {
                var (rhX, rhY, rhZ) = BimBuilder.ComputeHostedHandFromFacing(fx, fy, mirrored: false);
                Assert.Equal(0.0, rhZ, 6);
                Assert.Equal(fy, rhX, 6);
                Assert.Equal(-fx, rhY, 6);
                Assert.True(BimBuilder.IsHostedFrameRightHanded(rhX, rhY, fx, fy),
                    $"Unmirrored hosted door with facing=({fx},{fy}) must produce right-handed hand=({rhX},{rhY})");

                var (lhX, lhY, lhZ) = BimBuilder.ComputeHostedHandFromFacing(fx, fy, mirrored: true);
                Assert.Equal(0.0, lhZ, 6);
                Assert.Equal(-fy, lhX, 6);
                Assert.Equal(fx, lhY, 6);
                Assert.False(BimBuilder.IsHostedFrameRightHanded(lhX, lhY, fx, fy),
                    $"Explicitly mirrored hosted door with facing=({fx},{fy}) must produce left-handed hand=({lhX},{lhY})");
            }
        }
    }
}
