using System;
using System.Collections.Generic;
using System.Linq;
using Bimmux.RevitDaemon;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public class RampTypesAndPullTests
    {
        private const double MmToFt = 1.0 / 304.8;

        // ------------------------------------------------------------------
        // 1. Ramp own floor type thickness and naming decision
        // ------------------------------------------------------------------

        [Fact]
        public void DecideTypeByThickness_CreatesOwnWhenMissingAndReusesOnSecondRun()
        {
            var projectTypes = new List<(string Name, double? ThicknessMm, bool IsOwn, bool MaterialMatches)>
            {
                ("Generic - 150mm", 150.0, false, true)
            };

            // First run with --fallback-types: missing type is created under the requested name.
            var first = BimBuilder.DecideTypeByThickness(
                requestedName: "Ramp - 200mm",
                requestedThicknessMm: 200.0,
                defaultThicknessMm: 200.0,
                allowCreate: true,
                hasSeed: true,
                existingTypes: projectTypes);

            Assert.Equal(BimBuilder.ThicknessTypeDecisionKind.CreateOwn, first.Kind);
            Assert.Equal("Ramp - 200mm", first.TargetTypeName);

            // Without --fallback-types, missing named type is not invented.
            var strictMissing = BimBuilder.DecideTypeByThickness(
                requestedName: "Ramp - 200mm",
                requestedThicknessMm: 200.0,
                defaultThicknessMm: 200.0,
                allowCreate: false,
                hasSeed: true,
                existingTypes: projectTypes);

            Assert.Equal(BimBuilder.ThicknessTypeDecisionKind.FallbackOrMissing, strictMissing.Kind);

            // After creation, a second run reuses the own type even without --fallback-types.
            projectTypes.Add(("Ramp - 200mm", 200.0, true, true));
            var second = BimBuilder.DecideTypeByThickness(
                requestedName: "Ramp - 200mm",
                requestedThicknessMm: 200.0,
                defaultThicknessMm: 200.0,
                allowCreate: false,
                hasSeed: true,
                existingTypes: projectTypes);

            Assert.Equal(BimBuilder.ThicknessTypeDecisionKind.UseExisting, second.Kind);
            Assert.Equal("Ramp - 200mm", second.TargetTypeName);
        }

        [Fact]
        public void DecideTypeByThickness_UsesExistingMatchingTypeAsIsAndNeverMutatesForeignType()
        {
            var projectTypes = new List<(string Name, double? ThicknessMm, bool IsOwn, bool MaterialMatches)>
            {
                ("Ramp - 200mm", 200.0, false, false),
                ("Generic - 150mm", 150.0, false, true)
            };

            // Exact project type with matching thickness is used as-is (even if not created by bimmux).
            var exactMatch = BimBuilder.DecideTypeByThickness(
                requestedName: "Ramp - 200mm",
                requestedThicknessMm: 200.0,
                defaultThicknessMm: 200.0,
                allowCreate: true,
                hasSeed: true,
                existingTypes: projectTypes);

            Assert.Equal(BimBuilder.ThicknessTypeDecisionKind.UseExisting, exactMatch.Kind);
            Assert.Equal("Ramp - 200mm", exactMatch.TargetTypeName);

            // Project type with another thickness: with --fallback-types creates a size-suffixed own type.
            var conflictCreate = BimBuilder.DecideTypeByThickness(
                requestedName: "Generic - 150mm",
                requestedThicknessMm: 200.0,
                defaultThicknessMm: 200.0,
                allowCreate: true,
                hasSeed: true,
                existingTypes: projectTypes);

            Assert.Equal(BimBuilder.ThicknessTypeDecisionKind.CreateOwn, conflictCreate.Kind);
            Assert.Equal("Generic - 150mm (200)", conflictCreate.TargetTypeName);

            // Without --fallback-types before the sized own type exists: warns and keeps existing type.
            var conflictWarn = BimBuilder.DecideTypeByThickness(
                requestedName: "Generic - 150mm",
                requestedThicknessMm: 200.0,
                defaultThicknessMm: 200.0,
                allowCreate: false,
                hasSeed: true,
                existingTypes: projectTypes);

            Assert.Equal(BimBuilder.ThicknessTypeDecisionKind.WarnAndUseExisting, conflictWarn.Kind);
            Assert.Equal("Generic - 150mm", conflictWarn.TargetTypeName);
            Assert.Equal(150.0, conflictWarn.ExistingThicknessMm);

            // Once the sized own type exists from an earlier run, it is found without --fallback-types.
            projectTypes.Add(("Generic - 150mm (200)", 200.0, true, true));
            var conflictReuse = BimBuilder.DecideTypeByThickness(
                requestedName: "Generic - 150mm",
                requestedThicknessMm: 200.0,
                defaultThicknessMm: 200.0,
                allowCreate: false,
                hasSeed: true,
                existingTypes: projectTypes);

            Assert.Equal(BimBuilder.ThicknessTypeDecisionKind.UseExisting, conflictReuse.Kind);
            Assert.Equal("Generic - 150mm (200)", conflictReuse.TargetTypeName);
        }

        [Fact]
        public void DecideTypeByThickness_HandlesUnnamedMaterialConflictAndOmittedThickness()
        {
            var types = new List<(string Name, double? ThicknessMm, bool IsOwn, bool MaterialMatches)>
            {
                ("Generic - 150mm", 150.0, false, true),
                ("Ramp - 200mm", 200.0, true, false)
            };

            // Unnamed ramp gets a size-based name.
            var unnamed = BimBuilder.DecideTypeByThickness(
                requestedName: null,
                requestedThicknessMm: 250.0,
                defaultThicknessMm: 200.0,
                allowCreate: true,
                hasSeed: true,
                existingTypes: types);

            Assert.Equal(BimBuilder.ThicknessTypeDecisionKind.CreateOwn, unnamed.Kind);
            Assert.Equal("bimmux Ramp 250", unnamed.TargetTypeName);

            // Own type with right thickness but different explicit material gets a separate suffixed type.
            var matConflict = BimBuilder.DecideTypeByThickness(
                requestedName: "Ramp - 200mm",
                requestedThicknessMm: 200.0,
                defaultThicknessMm: 200.0,
                allowCreate: true,
                hasSeed: true,
                existingTypes: types);

            Assert.Equal(BimBuilder.ThicknessTypeDecisionKind.CreateOwn, matConflict.Kind);
            Assert.Equal("Ramp - 200mm (200)", matConflict.TargetTypeName);

            // When IR omits thickness, existing exact type is used as-is.
            var noThickness = BimBuilder.DecideTypeByThickness(
                requestedName: "Generic - 150mm",
                requestedThicknessMm: null,
                defaultThicknessMm: 200.0,
                allowCreate: false,
                hasSeed: true,
                existingTypes: types);

            Assert.Equal(BimBuilder.ThicknessTypeDecisionKind.UseExisting, noThickness.Kind);
            Assert.Equal("Generic - 150mm", noThickness.TargetTypeName);
        }

        [Theory]
        [InlineData(true, "Ramp - 200mm", true, true)]
        [InlineData(false, "Ramp - 200mm", true, false)]
        [InlineData(false, "", true, true)]
        [InlineData(true, "Ramp - 200mm", false, false)]
        public void WillCreateOwnRampFloorType_MatchesPlanAndApplyContract(
            bool fallbackTypes,
            string requestedType,
            bool hasSeed,
            bool expected)
        {
            Assert.Equal(expected, BimBuilder.WillCreateOwnRampFloorType(fallbackTypes, requestedType, hasSeed));
        }

        [Fact]
        public void ComputeVerticalRampThicknessFt_MatchesPerpendicularThicknessFormula()
        {
            // Horizontal slab: vertical == perpendicular
            Assert.Equal(200.0 * MmToFt, BimBuilder.ComputeVerticalRampThicknessFt(200.0 * MmToFt, 3600.0 * MmToFt, 0.0), 8);

            // 1:12 straight ramp (3600 mm run, 300 mm rise, 200 mm perpendicular thickness)
            double cos12 = 3600.0 / Math.Sqrt(3600.0 * 3600.0 + 300.0 * 300.0);
            double expected12 = (200.0 / cos12) * MmToFt;
            Assert.Equal(expected12, BimBuilder.ComputeVerticalRampThicknessFt(200.0 * MmToFt, 3600.0 * MmToFt, 300.0 * MmToFt), 8);

            // Extreme slope clamps at 2.5x perpendicular thickness (same as bimmux-geom)
            Assert.Equal(500.0 * MmToFt, BimBuilder.ComputeVerticalRampThicknessFt(200.0 * MmToFt, 100.0 * MmToFt, 1000.0 * MmToFt), 8);
        }

        // ------------------------------------------------------------------
        // 2. Slope arrow parameter resolution and pulled ramp geometry
        // ------------------------------------------------------------------

        [Fact]
        public void ResolveSlopeArrowSlopeAndTailZ_SupportsSlopeModeAndHeadTailOffsetsMode()
        {
            // Mode 1 ("Slope"): uses arrow ROOF_SLOPE and tail offset
            var slopeMode = BimBuilder.ResolveSlopeArrowSlopeAndTailZ(
                specifySlopeOrOffset: 1,
                arrowRoofSlope: 1.0 / 12.0,
                floorRoofSlope: 0.05,
                tailBaseZFt: 10.0,
                headBaseZFt: 10.0,
                tailHeightOffsetFt: 0.5,
                headHeightOffsetFt: 0.0,
                arrowLenXyFt: 12.0);
            Assert.Equal(10.5, slopeMode.TailZFt, 6);
            Assert.Equal(1.0 / 12.0, slopeMode.SlopeTan, 6);

            // Mode 0 ("Height at Tail"): uses head and tail heights (including downhill negative slope)
            var offsetUp = BimBuilder.ResolveSlopeArrowSlopeAndTailZ(
                specifySlopeOrOffset: 0,
                arrowRoofSlope: 0.0,
                floorRoofSlope: 0.1,
                tailBaseZFt: 0.0,
                headBaseZFt: 0.0,
                tailHeightOffsetFt: 1.0,
                headHeightOffsetFt: 2.5,
                arrowLenXyFt: 15.0);
            Assert.Equal(1.0, offsetUp.TailZFt, 6);
            Assert.Equal(0.1, offsetUp.SlopeTan, 6);

            var offsetDown = BimBuilder.ResolveSlopeArrowSlopeAndTailZ(
                specifySlopeOrOffset: 0,
                arrowRoofSlope: 0.0,
                floorRoofSlope: 0.1,
                tailBaseZFt: 0.0,
                headBaseZFt: 0.0,
                tailHeightOffsetFt: 2.5,
                headHeightOffsetFt: 1.0,
                arrowLenXyFt: 15.0);
            Assert.Equal(2.5, offsetDown.TailZFt, 6);
            Assert.Equal(-0.1, offsetDown.SlopeTan, 6);
        }

        [Theory]
        [InlineData(0.0)]    // +X
        [InlineData(180.0)]  // -X
        [InlineData(90.0)]   // +Y
        [InlineData(-90.0)]  // -Y
        [InlineData(30.0)]   // rotated 30 degrees
        public void ExtractPulledRampGeometry_RecoversStartEndHeightWidthInFourDirectionsAndRotated30Deg(double angleDeg)
        {
            double rad = angleDeg * Math.PI / 180.0;
            double dx = Math.Cos(rad);
            double dy = Math.Sin(rad);
            double rx = dy;
            double ry = -dx;

            double levelElevFt = 3000.0 * MmToFt;
            double baseOffsetFt = 150.0 * MmToFt;
            double runLenFt = 3600.0 * MmToFt;
            double widthFt = 1200.0 * MmToFt;
            double heightFt = 300.0 * MmToFt;
            double slopeTan = heightFt / runLenFt;

            double sx = 1000.0 * MmToFt;
            double sy = -500.0 * MmToFt;
            double ex = sx + dx * runLenFt;
            double ey = sy + dy * runLenFt;
            double halfW = widthFt * 0.5;

            var corners = new List<(double X, double Y)>
            {
                (sx + rx * halfW, sy + ry * halfW),
                (ex + rx * halfW, ey + ry * halfW),
                (ex - rx * halfW, ey - ry * halfW),
                (sx - rx * halfW, sy - ry * halfW)
            };

            var pulled = BimBuilder.ExtractPulledRampGeometry(
                boundaryVerticesFt: corners,
                allEdgesStraight: true,
                arrowTailFt: (sx, sy),
                arrowHeadFt: (ex, ey),
                tailZFt: levelElevFt + baseOffsetFt,
                signedSlopeTan: slopeTan,
                levelElevFt: levelElevFt);

            Assert.NotNull(pulled);
            Assert.True(pulled.IsRectangle);
            Assert.Equal(sx, pulled.StartFt.X, 6);
            Assert.Equal(sy, pulled.StartFt.Y, 6);
            Assert.Equal(levelElevFt + baseOffsetFt, pulled.StartFt.Z, 6);
            Assert.Equal(ex, pulled.EndFt.X, 6);
            Assert.Equal(ey, pulled.EndFt.Y, 6);
            Assert.Equal(levelElevFt + baseOffsetFt + heightFt, pulled.EndFt.Z, 6);
            Assert.Equal(widthFt, pulled.WidthFt, 6);
            Assert.Equal(heightFt, pulled.HeightFt, 6);
            Assert.Equal(slopeTan, pulled.SlopeTan, 6);
            Assert.Equal(baseOffsetFt, pulled.EffectiveBaseOffsetFt, 6);
        }

        [Fact]
        public void ExtractPulledRampGeometry_FlipsDownhillSlopeArrowAndExtrapolatesShortOffsetArrow()
        {
            // Rectangle along +X: X in [0, 12], Y in [-2, 2], rising from Z=1 at X=0 to Z=2 at X=12.
            // Slope arrow is drawn downhill from X=9 (Z=1.75) to X=3 (Z=1.25), slope = -1/12.
            var corners = new List<(double X, double Y)>
            {
                (0.0, -2.0),
                (12.0, -2.0),
                (12.0, 2.0),
                (0.0, 2.0)
            };

            var pulled = BimBuilder.ExtractPulledRampGeometry(
                boundaryVerticesFt: corners,
                allEdgesStraight: true,
                arrowTailFt: (9.0, 0.5),
                arrowHeadFt: (3.0, 0.5),
                tailZFt: 1.75,
                signedSlopeTan: -1.0 / 12.0,
                levelElevFt: 0.0);

            Assert.NotNull(pulled);
            Assert.True(pulled.IsRectangle);
            Assert.Equal(0.0, pulled.StartFt.X, 6);
            Assert.Equal(0.0, pulled.StartFt.Y, 6);
            Assert.Equal(1.0, pulled.StartFt.Z, 6);
            Assert.Equal(12.0, pulled.EndFt.X, 6);
            Assert.Equal(0.0, pulled.EndFt.Y, 6);
            Assert.Equal(2.0, pulled.EndFt.Z, 6);
            Assert.Equal(4.0, pulled.WidthFt, 6);
            Assert.Equal(1.0, pulled.HeightFt, 6);
            Assert.Equal(1.0 / 12.0, pulled.SlopeTan, 6);
            Assert.Equal(1.0, pulled.EffectiveBaseOffsetFt, 6);
        }

        [Fact]
        public void ExtractPulledRampGeometry_FlagsNonRectanglesAndAcceptsCollinearSplitRectangle()
        {
            // Trapezoid: wider at end (Y in [-3, 3]) than at start (Y in [-2, 2]).
            var trapezoid = new List<(double X, double Y)>
            {
                (0.0, -2.0),
                (12.0, -3.0),
                (12.0, 3.0),
                (0.0, 2.0)
            };
            var pulledTrap = BimBuilder.ExtractPulledRampGeometry(
                trapezoid, true, (0.0, 0.0), (12.0, 0.0), 0.0, 1.0 / 12.0, 0.0);

            Assert.NotNull(pulledTrap);
            Assert.False(pulledTrap.IsRectangle);
            Assert.Equal(1.0, pulledTrap.HeightFt, 6);
            Assert.Equal(6.0, pulledTrap.WidthFt, 6);
            Assert.Equal((0.0, 0.0, 0.0), pulledTrap.StartFt);
            Assert.Equal((12.0, 0.0, 1.0), pulledTrap.EndFt);

            // Rectangle with a curved edge flag -> non-rectangle
            var rectVerts = new List<(double X, double Y)>
            {
                (0.0, -2.0), (12.0, -2.0), (12.0, 2.0), (0.0, 2.0)
            };
            var pulledCurved = BimBuilder.ExtractPulledRampGeometry(
                rectVerts, allEdgesStraight: false, (0.0, 0.0), (12.0, 0.0), 0.0, 1.0 / 12.0, 0.0);
            Assert.NotNull(pulledCurved);
            Assert.False(pulledCurved.IsRectangle);

            // Rectangle with diagonal slope arrow -> not aligned with slope -> non-rectangle
            var pulledDiag = BimBuilder.ExtractPulledRampGeometry(
                rectVerts, allEdgesStraight: true, (0.0, -2.0), (12.0, 2.0), 0.0, 1.0 / 12.0, 0.0);
            Assert.NotNull(pulledDiag);
            Assert.False(pulledDiag.IsRectangle);

            // Rectangle with an extra collinear midpoint along one edge -> still a rectangle
            var splitRect = new List<(double X, double Y)>
            {
                (0.0, -2.0), (6.0, -2.0), (12.0, -2.0), (12.0, 2.0), (0.0, 2.0)
            };
            var pulledSplit = BimBuilder.ExtractPulledRampGeometry(
                splitRect, allEdgesStraight: true, (0.0, 0.0), (12.0, 0.0), 0.0, 1.0 / 12.0, 0.0);
            Assert.NotNull(pulledSplit);
            Assert.True(pulledSplit.IsRectangle);
        }

        // ------------------------------------------------------------------
        // 3. Round-trip: apply spec -> pull fields -> apply spec
        // ------------------------------------------------------------------

        [Theory]
        [InlineData(0.0)]
        [InlineData(90.0)]
        [InlineData(180.0)]
        [InlineData(-90.0)]
        [InlineData(30.0)]
        public void StraightRampRoundTrip_ApplySpecToPullFieldsToApplySpecIsExact(double angleDeg)
        {
            double rad = angleDeg * Math.PI / 180.0;
            double levelElevFt = 3000.0 * MmToFt;
            double baseOffsetFt = 120.0 * MmToFt;
            double runLenFt = 3600.0 * MmToFt;
            double widthFt = 1200.0 * MmToFt;
            double heightFt = 300.0 * MmToFt;

            var startIn = (500.0 * MmToFt, 800.0 * MmToFt, levelElevFt + baseOffsetFt);
            var endIn = (
                startIn.Item1 + Math.Cos(rad) * runLenFt,
                startIn.Item2 + Math.Sin(rad) * runLenFt,
                levelElevFt + baseOffsetFt + heightFt);

            // Step 1: initial apply spec
            var spec1 = BimBuilder.ComputeRampBoundaryAndSlope(
                curveStartFt: startIn,
                curveEndFt: endIn,
                widthFt: widthFt,
                baseLevelElevFt: levelElevFt,
                baseOffsetFt: baseOffsetFt,
                topLevelElevFt: null,
                explicitHeightFt: heightFt,
                explicitSlopeTan: null);

            // Step 2: pull from Revit sketch boundary + slope arrow
            var sketchVerts = spec1.BoundaryEdgesFt.Select(e => e.Start).ToList();
            var (tailZFt, slopeTan) = BimBuilder.ResolveSlopeArrowSlopeAndTailZ(
                specifySlopeOrOffset: 1,
                arrowRoofSlope: spec1.SlopeTan,
                floorRoofSlope: spec1.SlopeTan,
                tailBaseZFt: levelElevFt + spec1.BaseOffsetFt,
                headBaseZFt: levelElevFt + spec1.BaseOffsetFt,
                tailHeightOffsetFt: 0.0,
                headHeightOffsetFt: 0.0,
                arrowLenXyFt: spec1.RunLengthFt);

            var pulled = BimBuilder.ExtractPulledRampGeometry(
                boundaryVerticesFt: sketchVerts,
                allEdgesStraight: true,
                arrowTailFt: spec1.SlopeArrowTailFt,
                arrowHeadFt: spec1.SlopeArrowHeadFt,
                tailZFt: tailZFt,
                signedSlopeTan: slopeTan,
                levelElevFt: levelElevFt);

            Assert.NotNull(pulled);
            Assert.True(pulled.IsRectangle);

            // Step 3: re-apply from pulled fields (start, end, width, height, base_offset; no boundary)
            var spec2 = BimBuilder.ComputeRampBoundaryAndSlope(
                curveStartFt: pulled.StartFt,
                curveEndFt: pulled.EndFt,
                widthFt: pulled.WidthFt,
                baseLevelElevFt: levelElevFt,
                baseOffsetFt: pulled.EffectiveBaseOffsetFt,
                topLevelElevFt: null,
                explicitHeightFt: pulled.HeightFt,
                explicitSlopeTan: pulled.SlopeTan);

            Assert.Equal(spec1.RunLengthFt, spec2.RunLengthFt, 6);
            Assert.Equal(spec1.RiseFt, spec2.RiseFt, 6);
            Assert.Equal(spec1.SlopeTan, spec2.SlopeTan, 6);
            Assert.Equal(spec1.BaseOffsetFt, spec2.BaseOffsetFt, 6);
            Assert.Equal(spec1.SlopeArrowTailFt.X, spec2.SlopeArrowTailFt.X, 6);
            Assert.Equal(spec1.SlopeArrowTailFt.Y, spec2.SlopeArrowTailFt.Y, 6);
            Assert.Equal(spec1.SlopeArrowHeadFt.X, spec2.SlopeArrowHeadFt.X, 6);
            Assert.Equal(spec1.SlopeArrowHeadFt.Y, spec2.SlopeArrowHeadFt.Y, 6);

            Assert.Equal(spec1.BoundaryEdgesFt.Count, spec2.BoundaryEdgesFt.Count);
            for (int i = 0; i < spec1.BoundaryEdgesFt.Count; i++)
            {
                Assert.Equal(spec1.BoundaryEdgesFt[i].Start.X, spec2.BoundaryEdgesFt[i].Start.X, 6);
                Assert.Equal(spec1.BoundaryEdgesFt[i].Start.Y, spec2.BoundaryEdgesFt[i].Start.Y, 6);
                Assert.Equal(spec1.BoundaryEdgesFt[i].End.X, spec2.BoundaryEdgesFt[i].End.X, 6);
                Assert.Equal(spec1.BoundaryEdgesFt[i].End.Y, spec2.BoundaryEdgesFt[i].End.Y, 6);
            }
        }

        [Fact]
        public void NonRectangularRampRoundTrip_PreservesBoundaryAndSlopeArrow()
        {
            double levelElevFt = 0.0;
            double baseOffsetFt = 0.5;
            var trapVerts = new List<(double X, double Y)>
            {
                (0.0, -2.0),
                (12.0, -3.0),
                (12.0, 3.0),
                (0.0, 2.0)
            };

            var spec1 = BimBuilder.ComputeRampBoundaryAndSlope(
                curveStartFt: null,
                curveEndFt: null,
                widthFt: 4.0,
                baseLevelElevFt: levelElevFt,
                baseOffsetFt: baseOffsetFt,
                topLevelElevFt: null,
                explicitHeightFt: 1.0,
                explicitSlopeTan: null,
                explicitBoundaryVerticesFt: trapVerts,
                explicitSlopeArrowFt: ((0.0, 0.0), (12.0, 0.0)));

            var pulled = BimBuilder.ExtractPulledRampGeometry(
                boundaryVerticesFt: spec1.BoundaryEdgesFt.Select(e => e.Start).ToList(),
                allEdgesStraight: true,
                arrowTailFt: spec1.SlopeArrowTailFt,
                arrowHeadFt: spec1.SlopeArrowHeadFt,
                tailZFt: levelElevFt + spec1.BaseOffsetFt,
                signedSlopeTan: spec1.SlopeTan,
                levelElevFt: levelElevFt);

            Assert.NotNull(pulled);
            Assert.False(pulled.IsRectangle);

            var spec2 = BimBuilder.ComputeRampBoundaryAndSlope(
                curveStartFt: pulled.StartFt,
                curveEndFt: pulled.EndFt,
                widthFt: pulled.WidthFt,
                baseLevelElevFt: levelElevFt,
                baseOffsetFt: pulled.EffectiveBaseOffsetFt,
                topLevelElevFt: null,
                explicitHeightFt: pulled.HeightFt,
                explicitSlopeTan: pulled.SlopeTan,
                explicitBoundaryVerticesFt: trapVerts,
                explicitSlopeArrowFt: ((pulled.StartFt.X, pulled.StartFt.Y), (pulled.EndFt.X, pulled.EndFt.Y)));

            Assert.Equal(spec1.SlopeTan, spec2.SlopeTan, 6);
            Assert.Equal(spec1.RiseFt, spec2.RiseFt, 6);
            Assert.Equal(spec1.BaseOffsetFt, spec2.BaseOffsetFt, 6);
            Assert.Equal(spec1.BoundaryEdgesFt.Count, spec2.BoundaryEdgesFt.Count);
        }

        // ------------------------------------------------------------------
        // 4. DirectShape ramp spec storage decode and translation check
        // ------------------------------------------------------------------

        [Fact]
        public void DirectShapeRampSpec_DecodesRunsLandingsAndAppliesPureTranslation()
        {
            double mm(double v) => v * MmToFt;
            var spec = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["v"] = 1,
                ["level"] = "Level 1",
                ["type_name"] = "Ramp - 200mm",
                ["base_offset_ft"] = 0.0,
                ["width_ft"] = mm(1200.0),
                ["thickness_ft"] = mm(200.0),
                ["height_ft"] = mm(600.0),
                ["runs"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["type"] = "straight",
                        ["width_ft"] = mm(1200.0),
                        ["base_elevation_ft"] = 0.0,
                        ["height_ft"] = mm(300.0),
                        ["start_ft"] = new List<object> { 0.0, 0.0, 0.0 },
                        ["end_ft"] = new List<object> { mm(3600.0), 0.0, mm(300.0) }
                    },
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["type"] = "straight",
                        ["width_ft"] = mm(1200.0),
                        ["base_elevation_ft"] = mm(300.0),
                        ["height_ft"] = mm(300.0),
                        ["start_ft"] = new List<object> { mm(5100.0), 0.0, mm(300.0) },
                        ["end_ft"] = new List<object> { mm(8700.0), 0.0, mm(600.0) }
                    }
                },
                ["landings"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["elevation_ft"] = mm(300.0),
                        ["thickness_ft"] = mm(200.0),
                        ["boundary"] = new List<object>
                        {
                            new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { mm(3600), mm(-600), mm(300) }, ["end"] = new List<object> { mm(5100), mm(-600), mm(300) } },
                            new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { mm(5100), mm(-600), mm(300) }, ["end"] = new List<object> { mm(5100), mm(600), mm(300) } },
                            new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { mm(5100), mm(600), mm(300) }, ["end"] = new List<object> { mm(3600), mm(600), mm(300) } },
                            new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { mm(3600), mm(600), mm(300) }, ["end"] = new List<object> { mm(3600), mm(-600), mm(300) } }
                        }
                    }
                }
            };

            // Verify pure translation detection
            bool movedOk = BimBuilder.TryComputeRampSpecTranslationDelta(
                (0.0, mm(-600), mm(-200)),
                (mm(8700), mm(600), mm(600)),
                (mm(1000), mm(-1100), 0.0),
                (mm(9700), mm(100), mm(800)),
                out var deltaFt);
            Assert.True(movedOk);
            Assert.Equal(mm(1000), deltaFt.X, 6);
            Assert.Equal(mm(-500), deltaFt.Y, 6);
            Assert.Equal(mm(200), deltaFt.Z, 6);

            // Verify rotated/resized bbox is rejected
            bool resizedOk = BimBuilder.TryComputeRampSpecTranslationDelta(
                (0.0, mm(-600), mm(-200)),
                (mm(8700), mm(600), mm(600)),
                (0.0, mm(-600), mm(-200)),
                (mm(1200), mm(8100), mm(600)),
                out _);
            Assert.False(resizedOk);

            // Decode JSON round-trip with translation delta
            var parsed = JsonCodec.DeserializeObject(JsonCodec.Serialize(spec));
            var fields = new Dictionary<string, object>(StringComparer.Ordinal);
            bool ok = BimBuilder.DecodeDirectShapeRampSpecToFields(
                parsed,
                deltaFt,
                pt => new List<object> { Math.Round(pt.X * 304.8, 3), Math.Round(pt.Y * 304.8, 3), Math.Round(pt.Z * 304.8, 3) },
                ft => Math.Round(ft * 304.8, 3),
                fields);

            Assert.True(ok);
            Assert.Equal("Level 1", fields["level"]);
            Assert.Equal("Ramp - 200mm", fields["type_name"]);
            Assert.Equal(1200.0, Convert.ToDouble(fields["width"]), 3);
            Assert.Equal(200.0, Convert.ToDouble(fields["thickness"]), 3);
            Assert.Equal(600.0, Convert.ToDouble(fields["height"]), 3);
            Assert.Equal(200.0, Convert.ToDouble(fields["base_offset"]), 3);

            var runs = Assert.IsType<List<object>>(fields["runs"]);
            Assert.Equal(2, runs.Count);
            var r0 = Assert.IsType<Dictionary<string, object>>(runs[0]);
            var r0Start = Assert.IsType<List<object>>(r0["start"]);
            Assert.Equal(1000.0, Convert.ToDouble(r0Start[0]), 3);
            Assert.Equal(-500.0, Convert.ToDouble(r0Start[1]), 3);
            Assert.Equal(200.0, Convert.ToDouble(r0Start[2]), 3);
            Assert.Equal(200.0, Convert.ToDouble(r0["base_elevation"]), 3);

            var landings = Assert.IsType<List<object>>(fields["landings"]);
            var l0 = Assert.IsType<Dictionary<string, object>>(Assert.Single(landings));
            Assert.Equal(500.0, Convert.ToDouble(l0["elevation"]), 3);
            Assert.Equal(200.0, Convert.ToDouble(l0["thickness"]), 3);
        }
    }
}
