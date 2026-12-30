using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless pure-managed tests for ARC-240 (#119):
    /// - Custom curtain mullion profile validation (lines + 3-point arcs, loop closure, area, offset_x shift)
    /// - Rectangular dual-axis half-width decomposition &amp; shifted-rectangle profile fallback
    /// - Metric EN/RU mullion profile .rft template candidate discovery (excluding Imperial)
    /// - Existing MullionType diff detection (offset_x_mm, offset_y_mm, angle_deg, custom profile vs rectangular)
    /// - Per-segment mullion orientation planning (mirrored flip + rotation_deg + unsupported diagnostics)
    /// - Canonical Pull serialization of custom profile_curves/profile_polygon, dual-axis offsets, angle_deg,
    ///   and per-segment rotation_deg/mirrored.
    /// Zero RevitAPI.dll runtime dependency.
    /// </summary>
    public class CurtainMullionProfileTests
    {
        [Fact]
        public void ParseAndValidateMullionProfile_AcceptsLinesAndArcsAndAppliesOffsetXShift()
        {
            var def = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "mullion",
                ["name"] = "Mullion_Bevel_Arc",
                ["offset_x_mm"] = 15.0,
                ["offset_y_mm"] = 10.0,
                ["profile_curves"] = new List<object>
                {
                    new Dictionary<string, object>
                    {
                        ["type"] = "line",
                        ["start"] = new List<object> { -25.0, -60.0 },
                        ["end"] = new List<object> { 25.0, -60.0 }
                    },
                    new Dictionary<string, object>
                    {
                        ["type"] = "line",
                        ["start"] = new List<object> { 25.0, -60.0 },
                        ["end"] = new List<object> { 25.0, 40.0 }
                    },
                    new Dictionary<string, object>
                    {
                        ["type"] = "arc",
                        ["start"] = new List<object> { 25.0, 40.0 },
                        ["mid"] = new List<object> { 0.0, 65.0 },
                        ["end"] = new List<object> { -25.0, 40.0 }
                    },
                    new Dictionary<string, object>
                    {
                        ["type"] = "line",
                        ["start"] = new List<object> { -25.0, 40.0 },
                        ["end"] = new List<object> { -25.0, -60.0 }
                    }
                }
            };

            var spec = CurtainMullionProfileHelper.ParseAndValidateMullionProfile(def, shiftXMm: 15.0);

            Assert.True(spec.IsValid, spec.ValidationError);
            Assert.Equal(4, spec.Curves.Count);
            Assert.Equal("arc", spec.Curves[2].Type);
            Assert.Equal(15.0, spec.Curves[2].Mid[0], 3);
            Assert.Equal(65.0, spec.Curves[2].Mid[1], 3);
            Assert.True(spec.Polygon.Count > 10, "Arc segment must tessellate into smooth polygon points.");
            Assert.InRange(spec.MinU, -10.1, -9.9);
            Assert.InRange(spec.MaxU, 39.9, 40.1);
            Assert.InRange(spec.WidthMm, 49.9, 50.1);
            Assert.InRange(spec.DepthMm, 124.5, 125.5);
            Assert.True(spec.AreaMm2 > 5500.0);
        }

        [Fact]
        public void ParseAndValidateMullionProfile_RejectsOpenLoopAndDegradesCollinearArcToLine()
        {
            var openDef = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["profile_curves"] = new List<object>
                {
                    new Dictionary<string, object>
                    {
                        ["type"] = "line",
                        ["start"] = new List<object> { 0.0, 0.0 },
                        ["end"] = new List<object> { 50.0, 0.0 }
                    },
                    new Dictionary<string, object>
                    {
                        ["type"] = "line",
                        ["start"] = new List<object> { 50.0, 0.0 },
                        ["end"] = new List<object> { 50.0, 100.0 }
                    }
                }
            };
            var bad = CurtainMullionProfileHelper.ParseAndValidateMullionProfile(openDef);
            Assert.False(bad.IsValid);
            Assert.Contains("not closed", bad.ValidationError);

            var collinearArcDef = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["profile_curves"] = new List<object>
                {
                    new Dictionary<string, object>
                    {
                        ["type"] = "arc",
                        ["start"] = new List<object> { 0.0, 0.0 },
                        ["mid"] = new List<object> { 25.0, 0.0 },
                        ["end"] = new List<object> { 50.0, 0.0 }
                    },
                    new Dictionary<string, object>
                    {
                        ["type"] = "line",
                        ["start"] = new List<object> { 50.0, 0.0 },
                        ["end"] = new List<object> { 50.0, 100.0 }
                    },
                    new Dictionary<string, object>
                    {
                        ["type"] = "line",
                        ["start"] = new List<object> { 50.0, 100.0 },
                        ["end"] = new List<object> { 0.0, 100.0 }
                    },
                    new Dictionary<string, object>
                    {
                        ["type"] = "line",
                        ["start"] = new List<object> { 0.0, 100.0 },
                        ["end"] = new List<object> { 0.0, 0.0 }
                    }
                }
            };
            var degraded = CurtainMullionProfileHelper.ParseAndValidateMullionProfile(collinearArcDef);
            Assert.True(degraded.IsValid, degraded.ValidationError);
            Assert.Equal("line", degraded.Curves[0].Type);
        }

        [Fact]
        public void RectangularHalfWidthsAndShiftedRectangleFallback_HandleDualAxisOffsetX()
        {
            Assert.True(CurtainMullionProfileHelper.TryComputeRectangularHalfWidthsMm(60.0, 15.0, out double w1, out double w2));
            Assert.Equal(45.0, w1, 3);
            Assert.Equal(15.0, w2, 3);

            // Shift beyond half-width cannot be represented by positive Width1/Width2 -> falls back to shifted profile
            Assert.False(CurtainMullionProfileHelper.TryComputeRectangularHalfWidthsMm(50.0, 30.0, out _, out _));
            var shifted = CurtainMullionProfileHelper.BuildShiftedRectangleProfile(50.0, 120.0, 30.0);
            Assert.True(shifted.IsValid);
            Assert.Equal(4, shifted.Curves.Count);
            Assert.Equal(5.0, shifted.MinU, 3);
            Assert.Equal(55.0, shifted.MaxU, 3);
        }

        [Fact]
        public void FindMullionProfileTemplateCandidates_PrioritizesMullionProfileAndExcludesImperial()
        {
            var candidates = CurtainMullionProfileHelper.FindMullionProfileTemplateCandidates(
                revitVersion: "2026",
                appTemplatePath: @"C:\ProgramData\Autodesk\RVT 2026\Family Templates\English",
                envOverride: @"C:\Templates\English-Imperial",
                commonAppData: @"C:\ProgramData");

            Assert.NotEmpty(candidates);
            Assert.DoesNotContain(candidates, p => p.IndexOf("Imperial", StringComparison.OrdinalIgnoreCase) >= 0);
            int mullionIdx = candidates.FindIndex(p => p.EndsWith("Metric Profile-Mullion.rft", StringComparison.OrdinalIgnoreCase));
            int genericIdx = candidates.FindIndex(p => p.EndsWith("Metric Profile.rft", StringComparison.OrdinalIgnoreCase));
            Assert.True(mullionIdx >= 0 && genericIdx > mullionIdx, "Metric Profile-Mullion.rft must rank ahead of generic Metric Profile.rft.");
            Assert.Equal("bimmux_MullionProfile_Mullion_L_Profile", CurtainMullionProfileHelper.BuildProfileFamilyName("Mullion:L/Profile"));
        }

        [Fact]
        public void EvaluateMullionType_DetectsOffsetXAngleAndCustomProfileDiffsWithoutMutatingUnowned()
        {
            var unownedRect = new MullionTypeSnapshot
            {
                TypeName = "Mullion_L_Profile",
                WidthMm = 120.0,
                DepthMm = 120.0,
                OffsetMm = 10.0,
                OffsetYMm = 10.0,
                OffsetXMm = 0.0,
                AngleDeg = 0.0,
                ProfileFamilyName = null,
                MaterialName = "Aluminum"
            };

            var irCustom = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "mullion",
                ["name"] = "Mullion_L_Profile",
                ["width_mm"] = 120.0,
                ["depth_mm"] = 120.0,
                ["offset_x_mm"] = 15.0,
                ["offset_y_mm"] = 10.0,
                ["angle_deg"] = 15.0,
                ["material"] = "Aluminum",
                ["profile_polygon"] = new List<object>
                {
                    new List<object> { 0.0, 0.0 },
                    new List<object> { 120.0, 0.0 },
                    new List<object> { 120.0, 40.0 },
                    new List<object> { 40.0, 40.0 },
                    new List<object> { 40.0, 120.0 },
                    new List<object> { 0.0, 120.0 }
                }
            };

            var eval = CurtainTypeDiffHelper.EvaluateMullionType("Mullion_L_Profile", unownedRect, irCustom, isBimmuxOwned: false);
            Assert.Equal(ExistingTypeAction.WarnUnownedDiffers, eval.Action);
            Assert.Equal(CurtainTypeDiffHelper.CodeCurtainTypeDiffers, eval.WarningCode);
            string joined = string.Join(" | ", eval.Differences);
            Assert.Contains("offset_x", joined);
            Assert.Contains("angle", joined);
            Assert.Contains("custom profile", joined);

            // Existing unowned custom mullion with matching dims/offsets/angle is reused cleanly with zero warning.
            var unownedMatchingCustom = new MullionTypeSnapshot
            {
                TypeName = "Mullion_L_Profile",
                WidthMm = 120.0,
                DepthMm = 120.0,
                OffsetMm = 10.0,
                OffsetYMm = 10.0,
                OffsetXMm = 15.0,
                AngleDeg = 15.0,
                ProfileFamilyName = "CustomLProfile: Default",
                MaterialName = "Aluminum"
            };
            var matchEval = CurtainTypeDiffHelper.EvaluateMullionType("Mullion_L_Profile", unownedMatchingCustom, irCustom, isBimmuxOwned: false);
            Assert.Equal(ExistingTypeAction.NoChange, matchEval.Action);
            Assert.Null(matchEval.Warning);
        }

        [Fact]
        public void PlanMullionOrientation_HandlesFlipPriorityAngleAndUnsupportedDiagnostics()
        {
            var flipWp = CurtainMullionProfileHelper.PlanMullionOrientation(
                desiredRotationDeg: 45.0,
                desiredMirrored: true,
                canFlipWorkPlane: true,
                canFlipFacing: true,
                canFlipHand: false,
                isWorkPlaneFlipped: false,
                isFacingFlipped: false,
                isHandFlipped: false,
                hasWritableAngleParam: true,
                currentAngleDeg: 0.0);
            Assert.True(flipWp.FlipWorkPlane);
            Assert.False(flipWp.FlipFacing);
            Assert.Equal(45.0, flipWp.SetAngleDeg);
            Assert.False(flipWp.UnsupportedFlip);
            Assert.False(flipWp.UnsupportedRotation);
            Assert.Null(flipWp.Diagnostic);

            var unsupported = CurtainMullionProfileHelper.PlanMullionOrientation(
                desiredRotationDeg: 90.0,
                desiredMirrored: true,
                canFlipWorkPlane: false,
                canFlipFacing: false,
                canFlipHand: false,
                isWorkPlaneFlipped: false,
                isFacingFlipped: false,
                isHandFlipped: false,
                hasWritableAngleParam: false,
                currentAngleDeg: 0.0);
            Assert.True(unsupported.UnsupportedFlip);
            Assert.True(unsupported.UnsupportedRotation);
            Assert.Contains("flip", unsupported.Diagnostic, StringComparison.OrdinalIgnoreCase);
            Assert.Contains("rotation", unsupported.Diagnostic, StringComparison.OrdinalIgnoreCase);
        }

        [Fact]
        public void PullSerializationAndSegmentOverrides_RoundTripCustomProfileDualOffsetsAndMirroredCorner()
        {
            var spec = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["mullion_types"] = new List<object>
                {
                    new Dictionary<string, object>
                    {
                        ["column"] = 1,
                        ["row"] = 0,
                        ["side"] = "right",
                        ["type"] = "Mullion_L_Profile",
                        ["rotation_deg"] = 90.0,
                        ["mirrored"] = true
                    }
                }
            };
            var segOverrides = CurtainFidelityHelper.ResolveMullionSegmentOverrides(spec, colCount: 2, rowCount: 1);
            Assert.Single(segOverrides);
            var ov = segOverrides[(false, 2, 0)];
            Assert.Equal("Mullion_L_Profile", ov.TypeName);
            Assert.Equal(90.0, ov.RotationDeg);
            Assert.True(ov.Mirrored);

            // Pulled curtain spec emits rotation_deg & mirrored even when type matches wall type default.
            var defaultSlots = new Dictionary<string, string>(StringComparer.Ordinal)
            {
                ["left"] = "Mullion_L_Profile",
                ["right"] = "Mullion_L_Profile",
                ["bottom"] = "Mullion_L_Profile",
                ["top"] = "Mullion_L_Profile",
                ["vertical"] = "Mullion_L_Profile",
                ["horizontal"] = "Mullion_L_Profile"
            };
            var pulledCurtain = CurtainFidelityHelper.BuildCanonicalPulledCurtainSpec(
                columnSizes: new[] { 1200.0, 1200.0 },
                rowSizes: new[] { 3000.0 },
                defaultPanelName: "Panel_Glass",
                defaultPanelFullName: "System Panel: Panel_Glass",
                defaultContinuous: "vertical",
                defaultMullionBySlot: defaultSlots,
                skippedGridSegments: Array.Empty<(bool, int, int)>(),
                presentMullions: new (bool, int, int, string, double?, bool)[]
                {
                    (false, 0, 0, "Mullion_L_Profile", null, false),
                    (false, 1, 0, "Mullion_L_Profile", null, false),
                    (false, 2, 0, "Mullion_L_Profile", 90.0, true),
                    (true, 0, 0, "Mullion_L_Profile", null, false),
                    (true, 0, 1, "Mullion_L_Profile", null, false),
                    (true, 1, 0, "Mullion_L_Profile", null, false),
                    (true, 1, 1, "Mullion_L_Profile", null, false)
                },
                panels: Array.Empty<(int, int, string, string)>(),
                nodeJoins: Array.Empty<(int, int, string)>());

            Assert.True(pulledCurtain.TryGetValue("mullion_types", out var mtObj));
            var mtList = Assert.IsType<List<object>>(mtObj);
            Assert.Single(mtList);
            var mtItem = Assert.IsType<Dictionary<string, object>>(mtList[0]);
            Assert.Equal(1, mtItem["column"]);
            Assert.Equal(0, mtItem["row"]);
            Assert.Equal("right", mtItem["side"]);
            Assert.Equal("Mullion_L_Profile", mtItem["type"]);
            Assert.Equal(90.0, mtItem["rotation_deg"]);
            Assert.Equal(true, mtItem["mirrored"]);

            // Pulled mullion system_type exports profile_curves, profile_polygon, offset_x_mm, offset_y_mm, angle_deg.
            var sysTypes = new List<object>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var snap = new MullionTypeSnapshot
            {
                TypeName = "Mullion_Bevel_Arc",
                WidthMm = 50.0,
                DepthMm = 125.0,
                OffsetMm = 10.0,
                OffsetXMm = 15.0,
                OffsetYMm = 10.0,
                AngleDeg = 15.0,
                MaterialName = "Aluminum",
                ProfileCurves = new List<MullionProfileCurve2d>
                {
                    new MullionProfileCurve2d { Type = "line", Start = new[] { -25.0, -60.0 }, End = new[] { 25.0, -60.0 } },
                    new MullionProfileCurve2d { Type = "line", Start = new[] { 25.0, -60.0 }, End = new[] { 25.0, 40.0 } },
                    new MullionProfileCurve2d { Type = "arc", Start = new[] { 25.0, 40.0 }, Mid = new[] { 0.0, 65.0 }, End = new[] { -25.0, 40.0 } },
                    new MullionProfileCurve2d { Type = "line", Start = new[] { -25.0, 40.0 }, End = new[] { -25.0, -60.0 } }
                },
                ProfilePolygon = new List<double[]>
                {
                    new[] { -25.0, -60.0 },
                    new[] { 25.0, -60.0 },
                    new[] { 25.0, 40.0 },
                    new[] { 0.0, 65.0 },
                    new[] { -25.0, 40.0 }
                }
            };
            Assert.True(CurtainFidelityHelper.TryRegisterPulledMullionSystemType(snap, sysTypes, seen));
            var st = Assert.IsType<Dictionary<string, object>>(Assert.Single(sysTypes));
            Assert.Equal("mullion", st["kind"]);
            Assert.Equal("Mullion_Bevel_Arc", st["name"]);
            Assert.Equal(15.0, st["offset_x_mm"]);
            Assert.Equal(10.0, st["offset_y_mm"]);
            Assert.Equal(10.0, st["offset_mm"]);
            Assert.Equal(15.0, st["angle_deg"]);
            Assert.Equal(4, Assert.IsType<List<object>>(st["profile_curves"]).Count);
            Assert.Equal(5, Assert.IsType<List<object>>(st["profile_polygon"]).Count);
        }
    }
}
