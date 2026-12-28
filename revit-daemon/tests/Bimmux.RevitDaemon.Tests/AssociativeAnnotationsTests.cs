using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless pure-managed unit tests for ARC-215 Part B:
    /// reference scoring, associative cascade rebuilds, ApplyBatch recreated_sync_keys round-trip,
    /// measured[] drift warnings, single- vs multi-segment text override dispatch, and spot view validation.
    /// Zero RevitAPI.dll runtime dependency.
    /// </summary>
    public class AssociativeAnnotationsTests
    {
        private static ViewBasis3D MakePlanWallBasis(bool flipped)
        {
            // Horizontal wall from (0, 0, 0) to (10, 0, 0) ft in plan view (mm document units)
            return new ViewBasis3D(
                right: Vec3.BasisX,
                up: Vec3.BasisY,
                viewDir: Vec3.BasisZ,
                viewOrigin: Vec3.Zero,
                toFeetFactor: ViewCoordProjector.FeetPerMm,
                elementDir: Vec3.BasisX,
                elementLeft: Vec3.BasisY,
                elementOrigin: Vec3.Zero,
                elementFlipped: flipped);
        }

        // ------------------------------------------------------------------
        // 1. DimensionReferenceScoring (wall Flipped, extremal ends, mitred fallback, hints)
        // ------------------------------------------------------------------

        [Theory]
        [InlineData("left", false, true)]
        [InlineData("right", false, false)]
        [InlineData("left", true, false)]
        [InlineData("right", true, true)]
        public void WallSemanticSideIsExterior_RespectsWallFlipped(string face, bool flipped, bool expectedExterior)
        {
            Assert.Equal(expectedExterior, DimensionReferenceScoring.WallSemanticSideIsExterior(face, flipped));
        }

        [Fact]
        public void SelectBestCandidateIndex_WallSideFaces_RespectsFlippedFlag()
        {
            var candidates = new List<RefCandidate>
            {
                // 0: Exterior side face
                new RefCandidate(new Vec3(0, 1, 0), new Vec3(5, 0.5, 5), isFace: true, isEdge: false, isExteriorWallSide: true),
                // 1: Interior side face
                new RefCandidate(new Vec3(0, -1, 0), new Vec3(5, -0.5, 5), isFace: true, isEdge: false, isInteriorWallSide: true)
            };

            var unflipped = MakePlanWallBasis(flipped: false);
            Assert.Equal(0, DimensionReferenceScoring.SelectBestCandidateIndex(candidates, "left", null, unflipped));
            Assert.Equal(1, DimensionReferenceScoring.SelectBestCandidateIndex(candidates, "right", null, unflipped));

            // Flipping the wall swaps Exterior and Interior relative to geometric Left/Right
            var flipped = MakePlanWallBasis(flipped: true);
            Assert.Equal(1, DimensionReferenceScoring.SelectBestCandidateIndex(candidates, "left", null, flipped));
            Assert.Equal(0, DimensionReferenceScoring.SelectBestCandidateIndex(candidates, "right", null, flipped));
        }

        [Fact]
        public void SelectBestCandidateIndex_ExtremalStartEndTopBottom_SelectsOutermostMatchingPlanarFace()
        {
            var basis = MakePlanWallBasis(flipped: false);
            var candidates = new List<RefCandidate>
            {
                // 0: inner step face pointing -X at x=2 ft
                new RefCandidate(new Vec3(-1, 0, 0), new Vec3(2, 0, 5)),
                // 1: true start face pointing -X at x=0 ft (outermost along -X)
                new RefCandidate(new Vec3(-1, 0, 0), new Vec3(0, 0, 5)),
                // 2: inner step face pointing +X at x=8 ft
                new RefCandidate(new Vec3(1, 0, 0), new Vec3(8, 0, 5)),
                // 3: true end face pointing +X at x=10 ft (outermost along +X)
                new RefCandidate(new Vec3(1, 0, 0), new Vec3(10, 0, 5)),
                // 4: bottom face at z=0 ft
                new RefCandidate(new Vec3(0, 0, -1), new Vec3(5, 0, 0)),
                // 5: top face at z=10 ft
                new RefCandidate(new Vec3(0, 0, 1), new Vec3(5, 0, 10))
            };

            Assert.Equal(1, DimensionReferenceScoring.SelectBestCandidateIndex(candidates, "start", null, basis));
            Assert.Equal(3, DimensionReferenceScoring.SelectBestCandidateIndex(candidates, "end", null, basis));
            Assert.Equal(4, DimensionReferenceScoring.SelectBestCandidateIndex(candidates, "bottom", null, basis));
            Assert.Equal(5, DimensionReferenceScoring.SelectBestCandidateIndex(candidates, "top", null, basis));
        }

        [Fact]
        public void SelectBestCandidateIndex_MitredWallEnd_FallsBackToCornerVerticalEdge()
        {
            var basis = MakePlanWallBasis(flipped: false);
            double invSqrt2 = 1.0 / Math.Sqrt(2.0);
            var candidates = new List<RefCandidate>
            {
                // 0: 45-degree mitred end face (dot with +X is 0.707 < 0.85 threshold)
                new RefCandidate(new Vec3(invSqrt2, invSqrt2, 0), new Vec3(10, 0, 5), isFace: true, isEdge: false),
                // 1: side face pointing +Y
                new RefCandidate(new Vec3(0, 1, 0), new Vec3(5, 0.5, 5), isFace: true, isEdge: false),
                // 2: start corner vertical edge at x=0
                new RefCandidate(Vec3.Zero, new Vec3(0, 0.5, 5), isFace: false, isEdge: true),
                // 3: end corner vertical edge at x=10, y=+0.5 ft (3048 mm, 152.4 mm)
                new RefCandidate(Vec3.Zero, new Vec3(10, 0.5, 5), isFace: false, isEdge: true),
                // 4: end corner vertical edge at x=10, y=-0.5 ft (3048 mm, -152.4 mm)
                new RefCandidate(Vec3.Zero, new Vec3(10, -0.5, 5), isFace: false, isEdge: true)
            };

            // No face matches +X -> falls back to vertical edge closest to hint near (3048, -150) mm
            int bestEnd = DimensionReferenceScoring.SelectBestCandidateIndex(
                candidates, "end", hintPoint2d: (3048.0, -150.0), basis);
            Assert.Equal(4, bestEnd);

            // Hint near (3048, +150) mm picks the other mitred corner edge
            int bestEndTopCorner = DimensionReferenceScoring.SelectBestCandidateIndex(
                candidates, "end", hintPoint2d: (3048.0, 150.0), basis);
            Assert.Equal(3, bestEndTopCorner);
        }

        [Fact]
        public void SelectBestCandidateIndex_HintPointDisambiguatesParallelFacesAndNamedPlanes()
        {
            var basis = MakePlanWallBasis(flipped: false);
            var candidates = new List<RefCandidate>
            {
                // Split exterior faces at same Y=+0.5 ft, different X spans (x=2 ft vs x=8 ft)
                new RefCandidate(new Vec3(0, 1, 0), new Vec3(2, 0.5, 5), isFace: true, isExteriorWallSide: true, name: "LeftFaceA"),
                new RefCandidate(new Vec3(0, 1, 0), new Vec3(8, 0.5, 5), isFace: true, isExteriorWallSide: true, name: "LeftFaceB")
            };

            // 8 ft = 2438.4 mm
            int idxB = DimensionReferenceScoring.SelectBestCandidateIndex(
                candidates, "left", hintPoint2d: (2440.0, 152.0), basis);
            Assert.Equal(1, idxB);

            // 2 ft = 609.6 mm
            int idxA = DimensionReferenceScoring.SelectBestCandidateIndex(
                candidates, "left", hintPoint2d: (610.0, 152.0), basis);
            Assert.Equal(0, idxA);

            // Named plane exact match
            int namedIdx = DimensionReferenceScoring.SelectBestCandidateIndex(
                candidates, "plane", hintPoint2d: null, basis, anchorIndex: "leftfaceb");
            Assert.Equal(1, namedIdx);
        }

        [Fact]
        public void ComputeDimensionDirection2D_ResolvesOrientAndHintLinePerpendicular()
        {
            var h = DimensionReferenceScoring.ComputeDimensionDirection2D("linear", "horizontal", null);
            Assert.Equal(1.0, h.Du, 6);
            Assert.Equal(0.0, h.Dv, 6);

            var v = DimensionReferenceScoring.ComputeDimensionDirection2D("linear", "vertical", null);
            Assert.Equal(0.0, v.Du, 6);
            Assert.Equal(1.0, v.Dv, 6);

            // Vertical reference lines (along Y) -> aligned dimension measures horizontally along X
            var hints = new List<(bool IsLine, (double U, double V) A, (double U, double V) B)>
            {
                (true, (0.0, 0.0), (0.0, 5000.0)),
                (true, (3000.0, 0.0), (3000.0, 5000.0))
            };
            var aligned = DimensionReferenceScoring.ComputeDimensionDirection2D("aligned", null, hints);
            Assert.Equal(1.0, Math.Abs(aligned.Du), 6);
            Assert.Equal(0.0, Math.Abs(aligned.Dv), 6);
        }

        // ------------------------------------------------------------------
        // 2. Cascade Recovery: ShouldForceAssociativeRecreate & ApplyBatch resume
        // ------------------------------------------------------------------

        [Fact]
        public void ShouldForceAssociativeRecreate_HandlesMultiRefChainHostRecreatedAndShortenedChain()
        {
            var refs = new[] { "wall/west", "wall/mid", "wall/east" };
            var emptyRecreated = new HashSet<string>(StringComparer.Ordinal);
            var midRecreated = new HashSet<string>(StringComparer.Ordinal) { "wall/mid" };

            // Alive, no recreated host, liveRefCount == expectedRefCount -> no forced recreate
            Assert.False(AssociativeAnnotationHelpers.ShouldForceAssociativeRecreate(
                "dimension", isElementAlive: true, refs, emptyRecreated, liveReferenceCount: 3, expectedReferenceCount: 3));

            // Middle host wall recreated -> MUST force recreate 3-ref dimension chain
            Assert.True(AssociativeAnnotationHelpers.ShouldForceAssociativeRecreate(
                "dimension", isElementAlive: true, refs, midRecreated, liveReferenceCount: 3, expectedReferenceCount: 3));

            // Live Revit dimension silently shortened to 2 refs (expected 3) -> MUST force recreate
            Assert.True(AssociativeAnnotationHelpers.ShouldForceAssociativeRecreate(
                "dimension", isElementAlive: true, refs, emptyRecreated, liveReferenceCount: 2, expectedReferenceCount: 3));

            // Tag / Spot host recreated -> MUST force recreate
            Assert.True(AssociativeAnnotationHelpers.ShouldForceAssociativeRecreate(
                "tag", isElementAlive: true, new[] { "wall/mid" }, midRecreated));
            Assert.True(AssociativeAnnotationHelpers.ShouldForceAssociativeRecreate(
                "spot", isElementAlive: true, new[] { "wall/mid" }, midRecreated));

            // Tag / Spot unaffected host -> no forced recreate
            Assert.False(AssociativeAnnotationHelpers.ShouldForceAssociativeRecreate(
                "tag", isElementAlive: true, new[] { "wall/west" }, midRecreated));

            // Dead / cascade-deleted element -> MUST force recreate
            Assert.True(AssociativeAnnotationHelpers.ShouldForceAssociativeRecreate(
                "tag", isElementAlive: false, new[] { "wall/west" }, emptyRecreated));
        }

        [Fact]
        public void ApplyBatch_RecreatedSyncKeys_RoundTripsThroughResumeToken()
        {
            var batch1 = new ApplyBatch(budgetMs: 5000, resume: null);
            batch1.RecordRecreatedSyncKey("wall/02");
            batch1.RecordRecreatedSyncKey("wall/01");
            batch1.RecordRecreatedSyncKey("detail/axis_a");
            batch1.AdvanceTo(10);
            batch1.StopAt("elements");

            var result = batch1.ToResult(elementsTotal: 25);
            Assert.False((bool)result["complete"]);
            var resume = Assert.IsType<Dictionary<string, object>>(result["resume"]);
            var serializedKeys = Assert.IsAssignableFrom<IList<object>>(resume["recreated_sync_keys"]);
            Assert.Equal(new object[] { "detail/axis_a", "wall/01", "wall/02" }, serializedKeys);

            // Simulate JSON wire round-trip
            string wireJson = JsonCodec.Serialize(resume);
            var decodedResume = JsonCodec.DeserializeObject(wireJson);

            var batch2 = new ApplyBatch(budgetMs: 5000, resume: decodedResume);
            Assert.True(batch2.Resumed);
            Assert.Equal(10, batch2.NextIndex);
            Assert.Contains("wall/01", batch2.RecreatedSyncKeys);
            Assert.Contains("wall/02", batch2.RecreatedSyncKeys);
            Assert.Contains("detail/axis_a", batch2.RecreatedSyncKeys);
            Assert.Equal(3, batch2.RecreatedSyncKeys.Count);
        }

        // ------------------------------------------------------------------
        // 3. Dimension measured[] drift warnings (> 1.0 mm)
        // ------------------------------------------------------------------

        [Fact]
        public void CheckDimensionMeasuredDrift_PassesWithinOneMmAndWarnsAboveOneMm()
        {
            // Within 1.0 mm (0.8 mm drift) -> zero warnings
            var okWarnings = AssociativeAnnotationHelpers.CheckDimensionMeasuredDrift(
                "dim/span_1",
                expectedMeasuredIr: new[] { 3000.0, 2500.0 },
                actualMeasuredIr: new[] { 3000.8, 2499.2 },
                irUnitToMm: 1.0);
            Assert.Empty(okWarnings);

            // Exceeds 1.0 mm on segment 1 (1.5 mm drift) -> emits DRAWING_DIMENSION_DRIFT for segment 1 only
            var driftWarnings = AssociativeAnnotationHelpers.CheckDimensionMeasuredDrift(
                "dim/span_2",
                expectedMeasuredIr: new[] { 3000.0, 2500.0 },
                actualMeasuredIr: new[] { 3000.2, 2501.5 },
                irUnitToMm: 1.0);
            Assert.Single(driftWarnings);
            Assert.Equal("DRAWING_DIMENSION_DRIFT", driftWarnings[0]["code"]);
            Assert.Equal("dim/span_2", driftWarnings[0]["sync_key"]);
            Assert.Equal(1, driftWarnings[0]["segment_index"]);
            Assert.Equal(1.5, (double)driftWarnings[0]["drift_mm"], 3);

            // Meters document (irUnitToMm = 1000.0): 0.002 m = 2.0 mm drift -> emits warning
            var meterDrift = AssociativeAnnotationHelpers.CheckDimensionMeasuredDrift(
                "dim/meters",
                expectedMeasuredIr: new[] { 3.0 },
                actualMeasuredIr: new[] { 3.002 },
                irUnitToMm: 1000.0);
            Assert.Single(meterDrift);
            Assert.Equal("DRAWING_DIMENSION_DRIFT", meterDrift[0]["code"]);
            Assert.Equal(2.0, (double)meterDrift[0]["drift_mm"], 3);

            // Segment count mismatch -> emits DRAWING_DIMENSION_DRIFT
            var mismatch = AssociativeAnnotationHelpers.CheckDimensionMeasuredDrift(
                "dim/count_mismatch",
                expectedMeasuredIr: new[] { 3000.0, 2000.0 },
                actualMeasuredIr: new[] { 3000.0 },
                irUnitToMm: 1.0);
            Assert.Single(mismatch);
            Assert.Equal("DRAWING_DIMENSION_DRIFT", mismatch[0]["code"]);
        }

        // ------------------------------------------------------------------
        // 4. Single- vs Multi-segment text override dispatch
        // ------------------------------------------------------------------

        [Fact]
        public void DispatchDimensionTextOverrides_SingleVsMultiSegmentNeverWritesParentOnMultiSegment()
        {
            var ov = new DimensionTextOverrides("CA ", " TYP", "ABOVE", "BELOW", "EQ");

            // Single-segment (NumberOfSegments == 0): writes directly to Dimension
            int singleCalls = 0;
            var segIndicesSingle = new List<int>();
            AssociativeAnnotationHelpers.DispatchDimensionTextOverrides(
                numberOfSegments: 0,
                ov,
                writeSingleDimension: o =>
                {
                    singleCalls++;
                    Assert.Equal("EQ", o.ValueOverride);
                },
                writeSegment: (i, _) => segIndicesSingle.Add(i));
            Assert.Equal(1, singleCalls);
            Assert.Empty(segIndicesSingle);

            // Multi-segment (NumberOfSegments == 3): NEVER writes parent Dimension, iterates segments 0..2
            int multiParentCalls = 0;
            var segIndicesMulti = new List<int>();
            AssociativeAnnotationHelpers.DispatchDimensionTextOverrides(
                numberOfSegments: 3,
                ov,
                writeSingleDimension: _ => multiParentCalls++,
                writeSegment: (i, o) =>
                {
                    segIndicesMulti.Add(i);
                    Assert.Equal("CA ", o.Prefix);
                    Assert.Equal("EQ", o.ValueOverride);
                });
            Assert.Equal(0, multiParentCalls);
            Assert.Equal(new[] { 0, 1, 2 }, segIndicesMulti);
        }

        // ------------------------------------------------------------------
        // 5. Spot coordinate view validation, spot leader geometry & dim kind gate
        // ------------------------------------------------------------------

        [Theory]
        [InlineData("floor_plan", true)]
        [InlineData("ceiling_plan", true)]
        [InlineData("3d", true)]
        [InlineData("section", false)]
        [InlineData("elevation", false)]
        [InlineData("detail", false)]
        [InlineData("drafting", false)]
        [InlineData("sheet", false)]
        public void IsSpotCoordinateAllowedInViewKind_RejectsSectionAndElevation(string viewKind, bool expectedAllowed)
        {
            Assert.Equal(expectedAllowed, AssociativeAnnotationHelpers.IsSpotCoordinateAllowedInViewKind(viewKind));
        }

        [Theory]
        [InlineData("aligned", true)]
        [InlineData("linear", true)]
        [InlineData("angular", false)]
        [InlineData("radial", false)]
        [InlineData("diameter", false)]
        [InlineData("arc_length", false)]
        public void IsSupportedDimensionKind_AcceptsLinearAndAlignedOnly(string dimKind, bool expectedSupported)
        {
            Assert.Equal(expectedSupported, AssociativeAnnotationHelpers.IsSupportedDimensionKind(dimKind));
        }

        [Fact]
        public void ComputeSpotLeaderGeometry_EnforcesCoplanarityAndNonCoincidence()
        {
            var origin = new Vec3(10.0, 20.0, 5.0);
            var minStep = 0.05;

            // Without bend/end -> hasLeader=false, synthetic points are coplanar at z=5 and distinct
            var (hasLdr0, bend0, end0) = AssociativeAnnotationHelpers.ComputeSpotLeaderGeometry(
                origin, null, null, Vec3.BasisX, Vec3.BasisY, Vec3.BasisZ, minStep);
            Assert.False(hasLdr0);
            Assert.Equal(origin.Z, bend0.Z, 9);
            Assert.Equal(origin.Z, end0.Z, 9);
            Assert.True(origin.DistanceTo(bend0) > minStep);
            Assert.True(bend0.DistanceTo(end0) > minStep);
            Assert.True(origin.DistanceTo(end0) > minStep);

            // With bend/end on a different Z plane (z=0) -> projects onto origin's plane (z=5) with hasLeader=true
            var (hasLdr1, bend1, end1) = AssociativeAnnotationHelpers.ComputeSpotLeaderGeometry(
                origin,
                new Vec3(12.0, 22.0, 0.0),
                new Vec3(15.0, 22.0, 0.0),
                Vec3.BasisX, Vec3.BasisY, Vec3.BasisZ, minStep);
            Assert.True(hasLdr1);
            Assert.Equal(origin.Z, bend1.Z, 9);
            Assert.Equal(origin.Z, end1.Z, 9);
            Assert.Equal(12.0, bend1.X, 9);
            Assert.Equal(15.0, end1.X, 9);
        }

        [Fact]
        public void BuildDimensionRefsSignature_DetectsRefChangesWhileIgnoringWitnessLineMoves()
        {
            var refsA = new List<object>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["target_key"] = "wall/1" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["target_key"] = "wall/2" }
            };
            var refsB = new List<object>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["target_key"] = "wall/1" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["target_key"] = "wall/3" }
            };

            string sig1 = AssociativeAnnotationHelpers.BuildDimensionRefsSignature("view/L1", "aligned", null, refsA);
            string sig2 = AssociativeAnnotationHelpers.BuildDimensionRefsSignature("view/L1", "aligned", null, refsA);
            string sig3 = AssociativeAnnotationHelpers.BuildDimensionRefsSignature("view/L1", "aligned", null, refsB);

            Assert.Equal(sig1, sig2);
            Assert.NotEqual(sig1, sig3);
        }
    }
}
