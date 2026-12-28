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

        [Fact]
        public void ParseAndDispatchDimensionSegmentTexts_OverlaysDefaultsClearsStaleAndIgnoresOutOfRange()
        {
            var itemObj = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["prefix"] = "CA ",
                ["below"] = "TYP",
                ["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["segment_texts"] = new List<object>
                    {
                        new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["segment"] = 0L,
                            ["prefix"] = "MIN "
                        },
                        new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["segment"] = 1L,
                            ["replace"] = "EQ-SPAN",
                            ["below"] = ""
                        },
                        new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["segment"] = 7L,
                            ["prefix"] = "OUT-OF-RANGE"
                        },
                        new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["segment"] = -1L,
                            ["prefix"] = "NEGATIVE"
                        }
                    }
                }
            };

            var (defaults, segPatches) = AssociativeAnnotationHelpers.ParseDimensionTextOverrides(itemObj);
            Assert.Equal("CA ", defaults.Prefix);
            Assert.Equal("TYP", defaults.Below);
            Assert.Equal(string.Empty, defaults.ValueOverride);
            Assert.True(segPatches.ContainsKey(0));
            Assert.True(segPatches.ContainsKey(1));
            Assert.True(segPatches.ContainsKey(7));
            Assert.False(segPatches.ContainsKey(-1));

            // Simulate a 3-segment dimension that previously had stale overrides on all segments
            var liveSegments = new[]
            {
                new DimensionTextOverrides("OLD0", "S0", "A0", "B0", "R0"),
                new DimensionTextOverrides("OLD1", "S1", "A1", "B1", "R1"),
                new DimensionTextOverrides("OLD2", "S2", "A2", "B2", "R2")
            };

            Assert.True(AssociativeAnnotationHelpers.DimensionTextOverridesDiffer(
                3, defaults, segPatches, liveSingleOverrides: null, liveSegmentOverrides: liveSegments));

            int parentCalls = 0;
            AssociativeAnnotationHelpers.DispatchDimensionTextOverrides(
                numberOfSegments: 3,
                defaults,
                segPatches,
                writeSingleDimension: _ => parentCalls++,
                writeSegment: (idx, effective) => liveSegments[idx] = effective);

            Assert.Equal(0, parentCalls);

            // Segment 0: overlaid prefix="MIN ", inherited below="TYP", stale suffix/above/replace cleared to ""
            Assert.Equal(new DimensionTextOverrides("MIN ", "", "", "TYP", ""), liveSegments[0]);
            // Segment 1: inherited prefix="CA ", overlaid replace="EQ-SPAN", explicitly cleared below="", stale suffix/above cleared
            Assert.Equal(new DimensionTextOverrides("CA ", "", "", "", "EQ-SPAN"), liveSegments[1]);
            // Segment 2: pure top-level defaults, stale suffix/above/replace cleared to ""
            Assert.Equal(new DimensionTextOverrides("CA ", "", "", "TYP", ""), liveSegments[2]);

            // Now live state matches resolved IR -> no-op diff returns false
            Assert.False(AssociativeAnnotationHelpers.DimensionTextOverridesDiffer(
                3, defaults, segPatches, liveSingleOverrides: null, liveSegmentOverrides: liveSegments));

            // Clearing segment_texts and top-level defaults detects drift and writes "" to clear all segments
            var clearedItem = new Dictionary<string, object>(StringComparer.Ordinal);
            var (clearedDefaults, clearedPatches) = AssociativeAnnotationHelpers.ParseDimensionTextOverrides(clearedItem);
            Assert.True(AssociativeAnnotationHelpers.DimensionTextOverridesDiffer(
                3, clearedDefaults, clearedPatches, liveSingleOverrides: null, liveSegmentOverrides: liveSegments));

            AssociativeAnnotationHelpers.DispatchDimensionTextOverrides(
                3, clearedDefaults, clearedPatches,
                writeSingleDimension: _ => parentCalls++,
                writeSegment: (idx, effective) => liveSegments[idx] = effective);

            Assert.Equal(0, parentCalls);
            foreach (var seg in liveSegments)
                Assert.True(seg.IsEmpty);
            Assert.False(AssociativeAnnotationHelpers.DimensionTextOverridesDiffer(
                3, clearedDefaults, clearedPatches, liveSingleOverrides: null, liveSegmentOverrides: liveSegments));
        }

        [Fact]
        public void FormatPulledDimensionTextOverrides_HandlesUniformPerSegmentAndRoundTrip()
        {
            // 1. All segments empty -> empty top-level, no extensions.segment_texts
            var (emptyTop, emptySegs) = AssociativeAnnotationHelpers.FormatPulledDimensionTextOverrides(new[]
            {
                new DimensionTextOverrides("", "", "", "", ""),
                new DimensionTextOverrides("", "", "", "", "")
            });
            Assert.True(emptyTop.IsEmpty);
            Assert.Null(emptySegs);

            // 2. All segments share identical non-empty values -> top-level fields populated, no segment_texts
            var uniform = new DimensionTextOverrides("CA ", " TYP", "ABOVE", "BELOW", "");
            var (uniTop, uniSegs) = AssociativeAnnotationHelpers.FormatPulledDimensionTextOverrides(new[]
            {
                uniform,
                uniform,
                uniform
            });
            Assert.Equal(uniform, uniTop);
            Assert.Null(uniSegs);

            // 3. Differing per-segment overrides -> empty top-level, extensions.segment_texts with only non-empty fields/segments
            var perSegInput = new[]
            {
                new DimensionTextOverrides("MIN ", "", "", "", ""),
                new DimensionTextOverrides("", "", "", "", ""),
                new DimensionTextOverrides("", "", "", "TYP", "EQ-SPAN")
            };
            var (diffTop, diffSegs) = AssociativeAnnotationHelpers.FormatPulledDimensionTextOverrides(perSegInput);
            Assert.True(diffTop.IsEmpty);
            Assert.NotNull(diffSegs);
            Assert.Equal(2, diffSegs.Count);

            Assert.Equal(0, diffSegs[0]["segment"]);
            Assert.Equal("MIN ", diffSegs[0]["prefix"]);
            Assert.Equal(2, diffSegs[0].Count); // only segment + prefix

            Assert.Equal(2, diffSegs[1]["segment"]);
            Assert.Equal("TYP", diffSegs[1]["below"]);
            Assert.Equal("EQ-SPAN", diffSegs[1]["replace"]);
            Assert.Equal(3, diffSegs[1].Count); // only segment + below + replace

            // 4. Lossless round-trip: serialize pulled IR -> deserialize -> apply dispatch reproduces exact per-segment overrides
            var pulledDim = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["prefix"] = diffTop.Prefix,
                ["suffix"] = diffTop.Suffix,
                ["above"] = diffTop.Above,
                ["below"] = diffTop.Below,
                ["replace"] = diffTop.ValueOverride,
                ["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["segment_texts"] = new List<object>(diffSegs)
                }
            };
            var reparsedObj = JsonCodec.DeserializeObject(JsonCodec.Serialize(pulledDim));
            var (rtDefaults, rtPatches) = AssociativeAnnotationHelpers.ParseDimensionTextOverrides(reparsedObj);
            var roundTripped = new DimensionTextOverrides[3];
            AssociativeAnnotationHelpers.DispatchDimensionTextOverrides(
                3, rtDefaults, rtPatches,
                writeSingleDimension: _ => throw new InvalidOperationException("Must not write parent on multi-segment dim"),
                writeSegment: (idx, effective) => roundTripped[idx] = effective);

            Assert.Equal(perSegInput, roundTripped);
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

        // ------------------------------------------------------------------
        // 6. PR #41 review regression tests
        //    (multi-segment origin, symbol transform math, FamilyInstance start/end priority, spot bend coincidence)
        // ------------------------------------------------------------------

        [Fact]
        public void ResolveDimensionOrigin_SingleVsMultiSegment_NeverCallsSingleOriginOnMultiSegment()
        {
            // Multi-segment (NumberOfSegments >= 2): MUST NOT invoke getSingleOrigin (which throws in Revit)
            string seg0Origin = AssociativeAnnotationHelpers.ResolveDimensionOrigin(
                numberOfSegments: 3,
                getSingleOrigin: () => throw new InvalidOperationException("Dimension.Origin must not be accessed on multi-segment dimensions"),
                getFirstSegmentOrigin: () => "seg0_origin",
                getCurveOrigin: () => "curve_origin");
            Assert.Equal("seg0_origin", seg0Origin);

            // Multi-segment when segment 0 origin is null -> falls back to curve origin without touching getSingleOrigin
            string fallbackCurve = AssociativeAnnotationHelpers.ResolveDimensionOrigin(
                numberOfSegments: 2,
                getSingleOrigin: () => throw new InvalidOperationException("Dimension.Origin must not be accessed on multi-segment dimensions"),
                getFirstSegmentOrigin: () => null,
                getCurveOrigin: () => "curve_origin");
            Assert.Equal("curve_origin", fallbackCurve);

            // Single-segment (NumberOfSegments == 0): reads single origin, falls back to curve origin if null
            string single = AssociativeAnnotationHelpers.ResolveDimensionOrigin(
                numberOfSegments: 0,
                getSingleOrigin: () => "single_origin",
                getFirstSegmentOrigin: () => throw new InvalidOperationException("Should not read Segments on single-segment dim"),
                getCurveOrigin: () => "curve_origin");
            Assert.Equal("single_origin", single);

            string singleFallback = AssociativeAnnotationHelpers.ResolveDimensionOrigin(
                numberOfSegments: 0,
                getSingleOrigin: () => null,
                getFirstSegmentOrigin: () => null,
                getCurveOrigin: () => "curve_origin");
            Assert.Equal("curve_origin", singleFallback);

            Assert.False(AssociativeAnnotationHelpers.ShouldReadAreSegmentsEqual(0));
            Assert.False(AssociativeAnnotationHelpers.ShouldReadAreSegmentsEqual(1));
            Assert.True(AssociativeAnnotationHelpers.ShouldReadAreSegmentsEqual(2));
            Assert.True(AssociativeAnnotationHelpers.ShouldReadAreSegmentsEqual(4));
        }

        [Fact]
        public void AffineTransform3D_NestedMultiplyInverseAndRayTransform_RoundTripsRotatedAndMirrored()
        {
            // Outer: 90 deg CCW rotation around Z + translation (10, 20, 3)
            var outer = new AffineTransform3D(
                basisX: new Vec3(0, 1, 0),
                basisY: new Vec3(-1, 0, 0),
                basisZ: new Vec3(0, 0, 1),
                origin: new Vec3(10, 20, 3));

            // Inner: mirrored across local X (BasisX = -X) + translation (2, 0, 1)
            var inner = new AffineTransform3D(
                basisX: new Vec3(-1, 0, 0),
                basisY: new Vec3(0, 1, 0),
                basisZ: new Vec3(0, 0, 1),
                origin: new Vec3(2, 0, 1));

            var accum = outer.Multiply(inner);
            Assert.Equal(-1.0, accum.Determinant(), 9);

            // Local symbol point (1, 4, 2) with local outward normal (0, 0, 1)
            var localPt = new Vec3(1, 4, 2);
            var localNormal = new Vec3(0, 0, 1);
            var (worldPt, worldNormal) = accum.TransformHitToWorld(localPt, localNormal);

            // Inner maps (1, 4, 2) -> (1, 4, 3); outer maps (1, 4, 3) -> (10 - 4, 20 + 1, 3 + 3) = (6, 21, 6)
            Assert.Equal(6.0, worldPt.X, 9);
            Assert.Equal(21.0, worldPt.Y, 9);
            Assert.Equal(6.0, worldPt.Z, 9);
            Assert.Equal(0.0, worldNormal.X, 9);
            Assert.Equal(0.0, worldNormal.Y, 9);
            Assert.Equal(1.0, worldNormal.Z, 9);

            // World ray passing vertically through worldPt (6, 21, z) transformed into symbol space must pass through localPt
            var worldRayStart = new Vec3(6, 21, -100);
            var worldRayEnd = new Vec3(6, 21, 100);
            var (localStart, localEnd, localCenter) = accum.TransformRayToLocal(worldRayStart, worldRayEnd, worldPt);

            Assert.Equal(localPt.X, localCenter.X, 9);
            Assert.Equal(localPt.Y, localCenter.Y, 9);
            Assert.Equal(localPt.Z, localCenter.Z, 9);
            Assert.Equal(localPt.X, localStart.X, 9);
            Assert.Equal(localPt.Y, localStart.Y, 9);
            Assert.Equal(localPt.X, localEnd.X, 9);
            Assert.Equal(localPt.Y, localEnd.Y, 9);
        }

        [Fact]
        public void GetFamilyInstanceRefPriority_MatchesBuildPulledDimRefAndDimLineDir()
        {
            // Axis-aligned family: BasisX = +X, BasisY = +Y, BasisZ = +Z
            // Round-trip of BuildPulledDimRef (Front -> start, Back -> end) has dimLineDir along BasisY (+Y)
            var startAlongY = DimensionReferenceScoring.GetFamilyInstanceRefPriority(
                "start", Vec3.BasisX, Vec3.BasisY, Vec3.BasisZ, Vec3.BasisY);
            Assert.Equal(new[] { SemanticFamilyRefKind.Front, SemanticFamilyRefKind.Left }, startAlongY);

            var endAlongY = DimensionReferenceScoring.GetFamilyInstanceRefPriority(
                "end", Vec3.BasisX, Vec3.BasisY, Vec3.BasisZ, Vec3.BasisY);
            Assert.Equal(new[] { SemanticFamilyRefKind.Back, SemanticFamilyRefKind.Right }, endAlongY);

            // Unspecified/45-degree dimLineDir still prefers Front/Back matching BuildPulledDimRef
            var startDiag = DimensionReferenceScoring.GetFamilyInstanceRefPriority(
                "start", Vec3.BasisX, Vec3.BasisY, Vec3.BasisZ, new Vec3(1, 1, 0));
            Assert.Equal(SemanticFamilyRefKind.Front, startDiag[0]);

            // When dimLineDir runs along BasisX (e.g. door jambs along a wall), falls back to Left/Right first
            var startAlongX = DimensionReferenceScoring.GetFamilyInstanceRefPriority(
                "start", Vec3.BasisX, Vec3.BasisY, Vec3.BasisZ, Vec3.BasisX);
            Assert.Equal(new[] { SemanticFamilyRefKind.Left, SemanticFamilyRefKind.Front }, startAlongX);

            var endAlongX = DimensionReferenceScoring.GetFamilyInstanceRefPriority(
                "end", Vec3.BasisX, Vec3.BasisY, Vec3.BasisZ, Vec3.BasisX);
            Assert.Equal(new[] { SemanticFamilyRefKind.Right, SemanticFamilyRefKind.Back }, endAlongX);

            // Rotated 90 deg family (BasisX = +Y, BasisY = -X): dimLineDir along +X aligns with BasisY -> Front/Back first
            var rotStart = DimensionReferenceScoring.GetFamilyInstanceRefPriority(
                "start", new Vec3(0, 1, 0), new Vec3(-1, 0, 0), Vec3.BasisZ, Vec3.BasisX);
            Assert.Equal(new[] { SemanticFamilyRefKind.Front, SemanticFamilyRefKind.Left }, rotStart);

            // Left / Right always stay Left / Right regardless of rotation
            Assert.Equal(new[] { SemanticFamilyRefKind.Left }, DimensionReferenceScoring.GetFamilyInstanceRefPriority(
                "left", new Vec3(0, 1, 0), new Vec3(-1, 0, 0), Vec3.BasisZ, Vec3.BasisX));
            Assert.Equal(new[] { SemanticFamilyRefKind.Right }, DimensionReferenceScoring.GetFamilyInstanceRefPriority(
                "right", new Vec3(0, 1, 0), new Vec3(-1, 0, 0), Vec3.BasisZ, Vec3.BasisX));
        }

        [Fact]
        public void ComputeSpotLeaderGeometry_BendAtMinusRightStepWithNullEnd_GuaranteesNonCoincidence()
        {
            var origin = new Vec3(10.0, 20.0, 5.0);
            double minStep = 0.05;
            double defaultStep = 0.25; // matches ComputeSpotLeaderGeometry step = Math.Max(minStep, 0.25)

            // Exact edge case: bend = origin - right * step, end = null
            // Without coincidence guard, rawBend + right * step would land right back on origin!
            var bend = new Vec3(origin.X - defaultStep, origin.Y, origin.Z);
            var (hasLeader, finalBend, finalEnd) = AssociativeAnnotationHelpers.ComputeSpotLeaderGeometry(
                origin, bend, endFt: null, Vec3.BasisX, Vec3.BasisY, Vec3.BasisZ, minStep);

            Assert.True(hasLeader);
            Assert.Equal(origin.Z, finalBend.Z, 9);
            Assert.Equal(origin.Z, finalEnd.Z, 9);
            Assert.True(origin.DistanceTo(finalBend) > minStep, "origin and bend must not coincide");
            Assert.True(finalBend.DistanceTo(finalEnd) > minStep, "bend and end must not coincide");
            Assert.True(origin.DistanceTo(finalEnd) > minStep, "origin and end must not coincide");
        }
    }
}
