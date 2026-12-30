using System;
using System.Collections.Generic;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public class ProfileWallTests
    {
        [Fact]
        public void ComputeProfileWallConstraintTargets_PositiveBaseOffset1320_ClearsTopConstraintWithoutDoubleShift()
        {
            // Level 1 at Z=0 mm, wall profile starts at base_offset=1320 mm and reaches 3000 mm.
            // Even if previous session wall had a top-level constraint, ClearTopConstraint must be true.
            var pts = new List<Point3Mm>
            {
                new Point3Mm(0.0, 0.0, 1320.0),
                new Point3Mm(4000.0, 0.0, 1320.0),
                new Point3Mm(4000.0, 0.0, 3000.0),
                new Point3Mm(0.0, 0.0, 3000.0)
            };

            var targets = ProfileWallHelper.ComputeProfileWallConstraintTargets(
                pts,
                levelElevMm: 0.0,
                explicitBaseOffsetMm: 1320.0,
                explicitHeightMm: 1680.0);

            Assert.True(targets.ClearTopConstraint);
            Assert.True(targets.DerivedFromProfile);
            Assert.Equal(1320.0, targets.BaseOffsetMm, 4);
            Assert.Equal(1680.0, targets.HeightMm, 4);
            Assert.Equal(1320.0 / 304.8, targets.BaseOffsetFt, 6);
            Assert.Equal(1680.0 / 304.8, targets.HeightFt, 6);
        }

        [Fact]
        public void ComputeProfileWallConstraintTargets_HighBaseOffset2750_AndNegativeBaseOffset_AreExact()
        {
            // Positive base_offset = 2750 mm above Level 1 (0 mm), spanning 2750..4250 mm.
            var highOffset = ProfileWallHelper.ComputeProfileWallConstraintTargets(
                profileMinZMm: 2750.0,
                profileMaxZMm: 4250.0,
                levelElevMm: 0.0,
                explicitBaseOffsetMm: 2750.0,
                explicitHeightMm: 1500.0);

            Assert.True(highOffset.ClearTopConstraint);
            Assert.Equal(2750.0, highOffset.BaseOffsetMm, 4);
            Assert.Equal(1500.0, highOffset.HeightMm, 4);

            // Negative base_offset = -350 mm below Level 2 (3000 mm), spanning 2650..5650 mm.
            var negativeOffset = ProfileWallHelper.ComputeProfileWallConstraintTargets(
                profileMinZMm: 2650.0,
                profileMaxZMm: 5650.0,
                levelElevMm: 3000.0,
                explicitBaseOffsetMm: -350.0,
                explicitHeightMm: 3000.0);

            Assert.True(negativeOffset.ClearTopConstraint);
            Assert.Equal(-350.0, negativeOffset.BaseOffsetMm, 4);
            Assert.Equal(3000.0, negativeOffset.HeightMm, 4);
        }

        [Fact]
        public void ComputeProfileWallConstraintTargets_GableProfile_UsesFullPeakHeightAndClearsTopConstraint()
        {
            // Gable wall on Level 2 (Z=3200 mm): eaves at 5000 mm, ridge peak at 6800 mm.
            // Explicit IR height (eave height 1800 mm) must NOT compress the 3600 mm gable peak.
            var gablePoints = new List<Point3Mm>
            {
                new Point3Mm(0.0, 0.0, 3200.0),
                new Point3Mm(6000.0, 0.0, 3200.0),
                new Point3Mm(6000.0, 0.0, 5000.0),
                new Point3Mm(3000.0, 0.0, 6800.0),
                new Point3Mm(0.0, 0.0, 5000.0)
            };

            var targets = ProfileWallHelper.ComputeProfileWallConstraintTargets(
                gablePoints,
                levelElevMm: 3200.0,
                explicitBaseOffsetMm: 0.0,
                explicitHeightMm: 1800.0);

            Assert.True(targets.ClearTopConstraint);
            Assert.True(targets.DerivedFromProfile);
            Assert.Equal(0.0, targets.BaseOffsetMm, 4);
            Assert.Equal(3600.0, targets.HeightMm, 4);
        }

        [Fact]
        public void ComputeProfileWallConstraintTargets_DegenerateProfile_FallsBackToExplicitParameters()
        {
            var targets = ProfileWallHelper.ComputeProfileWallConstraintTargets(
                Array.Empty<Point3Mm>(),
                levelElevMm: 0.0,
                explicitBaseOffsetMm: 1320.0,
                explicitHeightMm: 1680.0);

            Assert.True(targets.ClearTopConstraint);
            Assert.False(targets.DerivedFromProfile);
            Assert.Equal(1320.0, targets.BaseOffsetMm, 4);
            Assert.Equal(1680.0, targets.HeightMm, 4);
        }

        [Fact]
        public void ResolveProfileWallJoinEnds_DefaultsToDisallow_RespectsBimcraftJoinFalseAndExplicitOverrides()
        {
            // 1. Default on create: disallow both ends (matching normal walls)
            var plain = new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "wall/profile_01" };
            Assert.Equal((false, false), ProfileWallHelper.ResolveProfileWallJoinEnds(plain, null, null));

            // 2. Default on update without join_ends or bimcraft_join: preserves existing join flags
            Assert.Equal((true, false), ProfileWallHelper.ResolveProfileWallJoinEnds(plain, true, false));
            Assert.Equal((false, false), ProfileWallHelper.ResolveProfileWallJoinEnds(plain, false, false));

            // 3. extensions.bimcraft_join: false disallows both ends on create AND update
            var extNoJoin = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "wall/profile_02",
                ["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["bimcraft_join"] = false
                }
            };
            Assert.Equal((false, false), ProfileWallHelper.ResolveProfileWallJoinEnds(extNoJoin, null, null));
            Assert.Equal((false, false), ProfileWallHelper.ResolveProfileWallJoinEnds(extNoJoin, true, true));

            // 4. Top-level bimcraft_join: false also disallows both ends
            var topNoJoin = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "wall/profile_03",
                ["bimcraft_join"] = false
            };
            Assert.Equal((false, false), ProfileWallHelper.ResolveProfileWallJoinEnds(topNoJoin, true, true));

            // 5. Explicit join_ends: true overrides both create and update
            var joinTrue = new Dictionary<string, object>(StringComparer.Ordinal) { ["join_ends"] = true };
            Assert.Equal((true, true), ProfileWallHelper.ResolveProfileWallJoinEnds(joinTrue, null, null));
            Assert.Equal((true, true), ProfileWallHelper.ResolveProfileWallJoinEnds(joinTrue, false, false));

            // 6. Explicit join_ends: false overrides even an existing joined wall
            var joinFalse = new Dictionary<string, object>(StringComparer.Ordinal) { ["join_ends"] = false };
            Assert.Equal((false, false), ProfileWallHelper.ResolveProfileWallJoinEnds(joinFalse, true, true));
        }

        [Fact]
        public void DoesLocationCurveDrift_CatchesJoinElongation_AndPassesWithinTolerance()
        {
            // Clean match within 1.0 mm tolerance
            var ok = ProfileWallHelper.DoesLocationCurveDrift(
                (0.0, 0.0), (4000.0, 0.0),
                (0.2, 0.1), (4000.4, -0.2),
                toleranceMm: 1.0);
            Assert.False(ok.Drifted);
            Assert.False(ok.IsReversed);
            Assert.True(ok.MaxDriftMm <= 1.0);

            // Reversed orientation within tolerance does NOT false-positive
            var okReversed = ProfileWallHelper.DoesLocationCurveDrift(
                (0.0, 0.0), (4000.0, 0.0),
                (4000.2, 0.0), (-0.3, 0.0),
                toleranceMm: 1.0);
            Assert.False(okReversed.Drifted);
            Assert.True(okReversed.IsReversed);
            Assert.True(okReversed.MaxDriftMm <= 1.0);

            // 90 mm join elongation at end triggers centerline restore
            var elongated90 = ProfileWallHelper.DoesLocationCurveDrift(
                (0.0, 0.0), (4000.0, 0.0),
                (0.0, 0.0), (4090.0, 0.0),
                toleranceMm: 1.0);
            Assert.True(elongated90.Drifted);
            Assert.False(elongated90.IsReversed);
            Assert.Equal(90.0, elongated90.MaxDriftMm, 3);
            Assert.Equal(90.0, elongated90.LengthDeltaMm, 3);

            // 125 mm join elongation at both ends (reversed curve) triggers restore and tracks orientation
            var elongated125 = ProfileWallHelper.DoesLocationCurveDrift(
                (1000.0, 2000.0), (1000.0, 6000.0),
                (1000.0, 6125.0), (1000.0, 1875.0),
                toleranceMm: 1.0);
            Assert.True(elongated125.Drifted);
            Assert.True(elongated125.IsReversed);
            Assert.Equal(125.0, elongated125.MaxDriftMm, 3);
            Assert.Equal(250.0, elongated125.LengthDeltaMm, 3);
        }

        [Fact]
        public void ComputeExpectedProfileBboxMm_ExpandsByHalfWallThicknessAlongNormal()
        {
            // X-aligned wall from X=0..4000 at Y=1000, Z=1320..3000, thickness=200 mm -> Y spans 900..1100
            var rawProfile = new List<object>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 0.0, 1000.0, 1320.0 }, ["end"] = new List<object> { 4000.0, 1000.0, 1320.0 } },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 4000.0, 1000.0, 1320.0 }, ["end"] = new List<object> { 4000.0, 1000.0, 3000.0 } },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 4000.0, 1000.0, 3000.0 }, ["end"] = new List<object> { 0.0, 1000.0, 3000.0 } },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 0.0, 1000.0, 3000.0 }, ["end"] = new List<object> { 0.0, 1000.0, 1320.0 } }
            };

            var pts = ProfileWallHelper.ExtractProfilePointsMm(rawProfile);
            var bbox = ProfileWallHelper.ComputeExpectedProfileBboxMm(pts, wallThicknessMm: 200.0);

            Assert.Equal(0.0, bbox.MinX, 4);
            Assert.Equal(4000.0, bbox.MaxX, 4);
            Assert.Equal(900.0, bbox.MinY, 4);
            Assert.Equal(1100.0, bbox.MaxY, 4);
            Assert.Equal(1320.0, bbox.MinZ, 4);
            Assert.Equal(3000.0, bbox.MaxZ, 4);
            Assert.Equal(4000.0, bbox.HorizontalSpanMm, 4);
        }

        [Fact]
        public void CompareProfileWallBbox_DetectsZShift_TopCompression_LengthElongation_AndEmitsZeroWarningsWhenMatching()
        {
            var expected = new ProfileWallBboxMm(
                minX: 0.0, minY: -100.0, minZ: 1320.0,
                maxX: 4000.0, maxY: 100.0, maxZ: 3000.0,
                horizontalSpanMm: 4000.0);

            // 1. Exact match (within 5 mm tolerance) -> no drift, null warning
            var matchingActual = new ProfileWallBboxMm(
                minX: 0.5, minY: -100.5, minZ: 1321.0,
                maxX: 3999.0, maxY: 100.5, maxZ: 2999.0);
            var matchCmp = ProfileWallHelper.CompareProfileWallBbox(expected, matchingActual, actualSketchLengthMm: 4001.0);
            Assert.False(matchCmp.HasDrift);
            Assert.Empty(matchCmp.Reasons);
            Assert.Null(ProfileWallHelper.BuildProfileWallVerifyWarning("wall/match", 101, matchCmp));

            // 2. Z shift (1320 -> 3000 mm, e.g. shifted by inherited level/base offset)
            var zShiftedActual = new ProfileWallBboxMm(
                minX: 0.0, minY: -100.0, minZ: 3000.0,
                maxX: 4000.0, maxY: 100.0, maxZ: 4680.0);
            var zShiftCmp = ProfileWallHelper.CompareProfileWallBbox(expected, zShiftedActual);
            Assert.True(zShiftCmp.HasDrift);
            Assert.Equal(1680.0, zShiftCmp.MinZDeltaMm, 3);
            Assert.Equal(1680.0, zShiftCmp.MaxZDeltaMm, 3);
            var zWarn = ProfileWallHelper.BuildProfileWallVerifyWarning("wall/z_shift", 102, zShiftCmp);
            Assert.NotNull(zWarn);
            Assert.Equal("profile_wall_verify", zWarn["source"]);
            Assert.Equal("warning", zWarn["severity"]);
            Assert.Equal("wall/z_shift", zWarn["sync_key"]);
            Assert.Equal(1680.0, (double)zWarn["delta_min_z_mm"], 2);

            // 3. Top compression (gable peak 4500 mm compressed to 3000 mm by inherited top constraint)
            var expectedGable = new ProfileWallBboxMm(
                minX: 0.0, minY: -100.0, minZ: 0.0,
                maxX: 6000.0, maxY: 100.0, maxZ: 4500.0,
                horizontalSpanMm: 6000.0);
            var compressedActual = new ProfileWallBboxMm(
                minX: 0.0, minY: -100.0, minZ: 0.0,
                maxX: 6000.0, maxY: 100.0, maxZ: 3000.0);
            var compressCmp = ProfileWallHelper.CompareProfileWallBbox(expectedGable, compressedActual);
            Assert.True(compressCmp.HasDrift);
            Assert.Equal(-1500.0, compressCmp.MaxZDeltaMm, 3);
            Assert.Equal(-1500.0, compressCmp.SpanZDeltaMm, 3);
            var compressWarn = ProfileWallHelper.BuildProfileWallVerifyWarning("wall/gable_compressed", 103, compressCmp);
            Assert.NotNull(compressWarn);
            Assert.Equal("profile_wall_verify", compressWarn["source"]);

            // 4. Length elongation (+110 mm from wall join)
            var elongatedActual = new ProfileWallBboxMm(
                minX: 0.0, minY: -100.0, minZ: 1320.0,
                maxX: 4110.0, maxY: 100.0, maxZ: 3000.0);
            var elongCmp = ProfileWallHelper.CompareProfileWallBbox(expected, elongatedActual, actualSketchLengthMm: 4110.0);
            Assert.True(elongCmp.HasDrift);
            Assert.Equal(110.0, elongCmp.MaxXDeltaMm, 3);
            Assert.Equal(110.0, elongCmp.SpanXDeltaMm, 3);
            Assert.Equal(110.0, elongCmp.SketchLengthDeltaMm.Value, 3);
            var elongWarn = ProfileWallHelper.BuildProfileWallVerifyWarning("wall/elongated", 104, elongCmp);
            Assert.NotNull(elongWarn);
            Assert.Equal(110.0, (double)elongWarn["sketch_length_delta_mm"], 2);
        }

        [Fact]
        public void ComputeExpectedProfileBboxMm_DiagonalWallAndMeterUnits_AreExact()
        {
            // 45-degree wall from (0,0) to (1m, 1m), Z = 0..3m, thickness = 200 mm
            var rawProfileMeters = new List<object>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 0.0, 0.0, 0.0 }, ["end"] = new List<object> { 1.0, 1.0, 0.0 } },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 1.0, 1.0, 0.0 }, ["end"] = new List<object> { 1.0, 1.0, 3.0 } },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 1.0, 1.0, 3.0 }, ["end"] = new List<object> { 0.0, 0.0, 3.0 } },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 0.0, 0.0, 3.0 }, ["end"] = new List<object> { 0.0, 0.0, 0.0 } }
            };

            var pts = ProfileWallHelper.ExtractProfilePointsMm(rawProfileMeters, unitToMmFactor: 1000.0);
            var bbox = ProfileWallHelper.ComputeExpectedProfileBboxMm(pts, wallThicknessMm: 200.0);

            double expectedPad = 100.0 / Math.Sqrt(2.0);
            Assert.Equal(-expectedPad, bbox.MinX, 3);
            Assert.Equal(1000.0 + expectedPad, bbox.MaxX, 3);
            Assert.Equal(-expectedPad, bbox.MinY, 3);
            Assert.Equal(1000.0 + expectedPad, bbox.MaxY, 3);
            Assert.Equal(0.0, bbox.MinZ, 3);
            Assert.Equal(3000.0, bbox.MaxZ, 3);
            Assert.Equal(1000.0 * Math.Sqrt(2.0), bbox.HorizontalSpanMm, 3);

            // Exact match passes; 100 mm diagonal sketch elongation triggers drift warning
            var okCmp = ProfileWallHelper.CompareProfileWallBbox(bbox, bbox, actualSketchLengthMm: bbox.HorizontalSpanMm);
            Assert.False(okCmp.HasDrift);
            Assert.Null(ProfileWallHelper.BuildProfileWallVerifyWarning("wall/diag_ok", 201, okCmp));

            var elongCmp = ProfileWallHelper.CompareProfileWallBbox(bbox, bbox, actualSketchLengthMm: bbox.HorizontalSpanMm + 100.0);
            Assert.True(elongCmp.HasDrift);
            Assert.Equal(100.0, elongCmp.SketchLengthDeltaMm.Value, 3);
            var warn = ProfileWallHelper.BuildProfileWallVerifyWarning("wall/diag_elong", 202, elongCmp);
            Assert.NotNull(warn);
            Assert.Equal("profile_wall_verify", warn["source"]);
        }

        [Fact]
        public void TryDeriveProfileCenterlineXyMm_ProfileOnlyWallsWithoutCurve_DeriveExactAxisAndDetectDrift()
        {
            // 1. Orthogonal gable wall with NO IR "curve" (profile-only): X=1000..5000 at Y=2500
            var gablePts = new List<Point3Mm>
            {
                new Point3Mm(1000.0, 2500.0, 0.0),
                new Point3Mm(5000.0, 2500.0, 0.0),
                new Point3Mm(5000.0, 2500.0, 2800.0),
                new Point3Mm(3000.0, 2500.0, 4400.0),
                new Point3Mm(1000.0, 2500.0, 2800.0)
            };

            Assert.True(ProfileWallHelper.TryDeriveProfileCenterlineXyMm(gablePts, out var sGable, out var eGable));
            Assert.Equal(1000.0, sGable.X, 4);
            Assert.Equal(2500.0, sGable.Y, 4);
            Assert.Equal(5000.0, eGable.X, 4);
            Assert.Equal(2500.0, eGable.Y, 4);

            // Detect 100 mm auto-join elongation on profile-only wall
            var drift = ProfileWallHelper.DoesLocationCurveDrift(sGable, eGable, (1000.0, 2500.0), (5100.0, 2500.0));
            Assert.True(drift.Drifted);
            Assert.Equal(100.0, drift.MaxDriftMm, 3);

            // 2. Diagonal profile-only wall from (100, 200) to (1100, 1200)
            var diagPts = new List<Point3Mm>
            {
                new Point3Mm(100.0, 200.0, 1320.0),
                new Point3Mm(1100.0, 1200.0, 1320.0),
                new Point3Mm(1100.0, 1200.0, 3000.0),
                new Point3Mm(100.0, 200.0, 3000.0)
            };
            Assert.True(ProfileWallHelper.TryDeriveProfileCenterlineXyMm(diagPts, out var sDiag, out var eDiag));
            Assert.Equal(100.0, sDiag.X, 3);
            Assert.Equal(200.0, sDiag.Y, 3);
            Assert.Equal(1100.0, eDiag.X, 3);
            Assert.Equal(1200.0, eDiag.Y, 3);

            // 3. Explicit axis endpoints override profile derivation when provided
            Assert.True(ProfileWallHelper.TryDeriveProfileCenterlineXyMm(
                gablePts, out var sExp, out var eExp, axisStartMm: (950.0, 2500.0), axisEndMm: (5050.0, 2500.0)));
            Assert.Equal(950.0, sExp.X, 4);
            Assert.Equal(5050.0, eExp.X, 4);

            // 4. Degenerate profile returns false
            Assert.False(ProfileWallHelper.TryDeriveProfileCenterlineXyMm(
                new List<Point3Mm> { new Point3Mm(0.0, 0.0, 0.0), new Point3Mm(0.0, 0.0, 3000.0) },
                out _, out _));
        }

        [Fact]
        public void CompareProfileWallBbox_CurtainWallMullionDepth_DoesNotFalseWarn_ButStillCatchesZAndSketchDrift()
        {
            // Profiled curtain wall: Wall.Width == 0 so expected Y is [1000, 1000], while actual Revit bbox
            // includes 150 mm mullion depth (Y = [925, 1075]).
            var expectedCurtain = new ProfileWallBboxMm(
                minX: 0.0, minY: 1000.0, minZ: 1320.0,
                maxX: 4000.0, maxY: 1000.0, maxZ: 3000.0,
                horizontalSpanMm: 4000.0);

            var actualWithMullions = new ProfileWallBboxMm(
                minX: 0.0, minY: 925.0, minZ: 1320.0,
                maxX: 4000.0, maxY: 1075.0, maxZ: 3000.0);

            // Ignoring normal-axis mullion thickness produces zero warnings when Z and sketch length match
            var okCmp = ProfileWallHelper.CompareProfileWallBbox(
                expectedCurtain,
                actualWithMullions,
                actualSketchLengthMm: 4000.0,
                checkZAndSketchLengthOnly: true);
            Assert.False(okCmp.HasDrift);
            Assert.Null(ProfileWallHelper.BuildProfileWallVerifyWarning("wall/curtain_ok", 301, okCmp));

            // Z shift still triggers warning on profiled curtain wall
            var shiftedCurtain = new ProfileWallBboxMm(
                minX: 0.0, minY: 925.0, minZ: 3000.0,
                maxX: 4000.0, maxY: 1075.0, maxZ: 4680.0);
            var zCmp = ProfileWallHelper.CompareProfileWallBbox(
                expectedCurtain,
                shiftedCurtain,
                actualSketchLengthMm: 4000.0,
                checkZAndSketchLengthOnly: true);
            Assert.True(zCmp.HasDrift);
            Assert.Equal(1680.0, zCmp.MinZDeltaMm, 3);

            // Sketch elongation still triggers warning on profiled curtain wall
            var elongCmp = ProfileWallHelper.CompareProfileWallBbox(
                expectedCurtain,
                actualWithMullions,
                actualSketchLengthMm: 4110.0,
                checkZAndSketchLengthOnly: true);
            Assert.True(elongCmp.HasDrift);
            Assert.Equal(110.0, elongCmp.SketchLengthDeltaMm.Value, 3);
        }
    }
}
