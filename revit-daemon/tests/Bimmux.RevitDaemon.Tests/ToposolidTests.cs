using System;
using System.Collections.Generic;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public class ToposolidTests
    {
        [Fact]
        public void ResolveToposolidThicknessMm_ReadsExplicitMmAndDocumentUnits()
        {
            var mmEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["thickness_mm"] = 150.0
            };
            Assert.Equal(150.0, BimBuilder.ResolveToposolidThicknessMm(mmEl, docUnitsToMm: 1000.0));

            var depthMmEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["depth_mm"] = 250.0
            };
            Assert.Equal(250.0, BimBuilder.ResolveToposolidThicknessMm(depthMmEl, docUnitsToMm: 1.0));

            var metersEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["thickness"] = 0.35
            };
            Assert.Equal(350.0, BimBuilder.ResolveToposolidThicknessMm(metersEl, docUnitsToMm: 1000.0).Value, 6);

            var zeroEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["thickness_mm"] = 0.0
            };
            Assert.Null(BimBuilder.ResolveToposolidThicknessMm(zeroEl, docUnitsToMm: 1.0));
            Assert.Null(BimBuilder.ResolveToposolidThicknessMm(new Dictionary<string, object>(), docUnitsToMm: 1.0));
        }

        [Fact]
        public void PickFallbackVariableLayerIndex_PrefersLastNonMembraneCoreLayer()
        {
            var layers = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["function"] = "finish", ["thickness_mm"] = 30.0 },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["function"] = "structure", ["thickness_mm"] = 200.0 },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["function"] = "structure", ["thickness_mm"] = 400.0 },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["function"] = "membrane", ["thickness_mm"] = 0.0 }
            };
            Assert.Equal(2, BimBuilder.PickFallbackVariableLayerIndex(layers));

            var onlyMembrane = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["function"] = "membrane", ["thickness_mm"] = 0.0 }
            };
            Assert.Equal(-1, BimBuilder.PickFallbackVariableLayerIndex(onlyMembrane));
            Assert.Equal(-1, BimBuilder.PickFallbackVariableLayerIndex(new List<Dictionary<string, object>>()));
        }

        [Fact]
        public void ExtractToposolidOpeningLoopsRaw_AcceptsBareLoopsAndBoundaryWrappers()
        {
            var bareLoop = new List<object>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line" }
            };
            var wrappedLoop = new List<object>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line" }
            };
            var el = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["openings"] = new List<object>
                {
                    bareLoop,
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["boundary"] = wrappedLoop },
                    new List<object>(),
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["boundary"] = new List<object>() }
                }
            };

            var loops = BimBuilder.ExtractToposolidOpeningLoopsRaw(el);
            Assert.Equal(2, loops.Count);
            Assert.Single(loops[0]);
            Assert.Equal(2, loops[1].Count);
        }

        [Fact]
        public void ExtractToposolidSplitLinesRaw_ReadsDirectAndBimcraftExtensionAndFiltersDegenerate()
        {
            var extOnly = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["bimcraft_split_lines"] = new List<object>
                    {
                        new List<object> { new List<object> { 0.0, 0.0 }, new List<object> { 5000.0, 4000.0 } },
                        new List<object> { new List<object> { 100.0, 100.0 }, new List<object> { 100.0, 100.0 } }
                    }
                }
            };
            var fromExt = BimBuilder.ExtractToposolidSplitLinesRaw(extOnly);
            Assert.Single(fromExt);
            Assert.Equal((0.0, 0.0), fromExt[0].Start);
            Assert.Equal((5000.0, 4000.0), fromExt[0].End);

            var withDirect = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["split_lines"] = new List<object>
                {
                    new List<object> { new List<object> { 1000.0, 2000.0, 50.0 }, new List<object> { 3000.0, 2000.0, 100.0 } }
                },
                ["extensions"] = extOnly["extensions"]
            };
            var fromDirect = BimBuilder.ExtractToposolidSplitLinesRaw(withDirect);
            Assert.Single(fromDirect);
            Assert.Equal((1000.0, 2000.0), fromDirect[0].Start);
            Assert.Equal((3000.0, 2000.0), fromDirect[0].End);
        }

        [Fact]
        public void DeduplicateAndFindNearestPointXy_SnapsWithinTolerance()
        {
            double tol = BimBuilder.ToposolidVertexSnapTolFt;
            var pts = new List<(double X, double Y, double Z)>
            {
                (0.0, 0.0, 1.0),
                (0.0005, 0.0005, 9.0), // within 1 mm of first point -> ignored
                (10.0, 0.0, 2.0),
                (10.0, 10.0, 3.0)
            };

            var dedup = BimBuilder.DeduplicatePointsXy(pts, tol);
            Assert.Equal(3, dedup.Count);
            Assert.Equal(1.0, dedup[0].Z);

            Assert.Equal(1, BimBuilder.FindNearestPointXyIndex(dedup, 10.0005, -0.0005, tol));
            Assert.Equal(-1, BimBuilder.FindNearestPointXyIndex(dedup, 5.0, 5.0, tol));
        }

        [Fact]
        public void ComputeToposolidVertexOffsetDeltaFt_KeepsPointsAbsoluteWithNonZeroOffset()
        {
            // Level at 0, toposolid offset = -200 mm (-0.656168 ft), target absolute point Z = +500 mm (+1.640420 ft).
            double flatBaseZFt = -200.0 / 304.8;
            double targetAbsZFt = 500.0 / 304.8;
            double deltaFt = BimBuilder.ComputeToposolidVertexOffsetDeltaFt(targetAbsZFt, flatBaseZFt);
            // Applying deltaFt from flatBaseZFt lands at exact targetAbsZFt (offset is not added twice).
            Assert.Equal(targetAbsZFt, flatBaseZFt + deltaFt, 8);
        }

        [Fact]
        public void ShouldEmitPulledToposolidPoints_OnlyWhenShapeEdited()
        {
            double flatZ = -200.0 / 304.8;
            var flatCorners = new List<(double X, double Y, double Z)>
            {
                (0.0, 0.0, flatZ),
                (10.0, 0.0, flatZ),
                (10.0, 10.0, flatZ),
                (0.0, 10.0, flatZ)
            };

            Assert.False(BimBuilder.ShouldEmitPulledToposolidPoints(flatCorners, flatZ, hasNonCornerVertex: false, hasUserSplitLines: false));
            Assert.True(BimBuilder.ShouldEmitPulledToposolidPoints(flatCorners, flatZ, hasNonCornerVertex: true, hasUserSplitLines: false));
            Assert.True(BimBuilder.ShouldEmitPulledToposolidPoints(flatCorners, flatZ, hasNonCornerVertex: false, hasUserSplitLines: true));

            var slopedCorners = new List<(double X, double Y, double Z)>(flatCorners);
            slopedCorners[2] = (10.0, 10.0, flatZ + 0.5);
            Assert.True(BimBuilder.ShouldEmitPulledToposolidPoints(slopedCorners, flatZ, hasNonCornerVertex: false, hasUserSplitLines: false));
        }

        [Fact]
        public void CanonicalizePulledSplitLines_DeduplicatesReversedAndSortsDeterministically()
        {
            var raw = new List<((double X, double Y) Start, (double X, double Y) End)>
            {
                ((5000.0, 0.0), (0.0, 0.0)),
                ((0.0, 0.0), (5000.0, 0.0)), // reversed duplicate
                ((2000.0, 3000.0), (2000.0, 3000.0)), // degenerate
                ((0.0, 4000.0), (10000.0, 4000.0))
            };

            var canonical = BimBuilder.CanonicalizePulledSplitLines(raw);
            Assert.Equal(2, canonical.Count);
            Assert.Equal(((0.0, 0.0), (5000.0, 0.0)), canonical[0]);
            Assert.Equal(((0.0, 4000.0), (10000.0, 4000.0)), canonical[1]);
        }

        [Theory]
        [InlineData(1000.0, true, "CreateOwn", "Grass (200)")]
        [InlineData(1000.0, false, "WarnAndUseExisting", "Grass")]
        [InlineData(200.0, true, "UseExisting", "Grass")]
        public void ToposolidType_OfAnotherAuthor_IsUsedOnlyWithTheSameThickness(
            double existingMm, bool allowCreate, string expectedKind, string expectedName)
        {
            var existing = new List<(string Name, double? ThicknessMm, bool IsOwn, bool MaterialMatches)>
            {
                ("Grass", existingMm, false, true)
            };

            var decision = BimBuilder.DecideTypeByThickness(
                "Grass", 200.0, 200.0, allowCreate, hasSeed: true, existing, "bimmux Toposolid ");

            Assert.Equal(expectedKind, decision.Kind.ToString());
            Assert.Equal(expectedName, decision.TargetTypeName);
        }

        [Fact]
        public void ToposolidType_WithoutName_GetsItsNameFromTheThickness()
        {
            var decision = BimBuilder.DecideTypeByThickness(
                null, 200.0, 200.0, allowCreate: true, hasSeed: true,
                new List<(string Name, double? ThicknessMm, bool IsOwn, bool MaterialMatches)>(), "bimmux Toposolid ");

            Assert.Equal("bimmux Toposolid 200", decision.TargetTypeName);
        }

        [Theory]
        [InlineData(true, 200.0, true, true)]
        [InlineData(false, 200.0, true, false)]
        [InlineData(true, null, true, false)]
        [InlineData(true, 200.0, false, false)]
        public void WillCreateOwnToposolidType_MatchesApply(bool fallback, double? thicknessMm, bool hasSeed, bool expected) =>
            Assert.Equal(expected, BimBuilder.WillCreateOwnToposolidType(fallback, "Grass", thicknessMm, hasSeed));

        [Theory]
        [InlineData(true, 200.0, 100.0, true)]
        [InlineData(false, 200.0, 100.0, false)]
        [InlineData(true, 200.0, 200.01, false)]
        [InlineData(true, null, 100.0, false)]
        [InlineData(true, 200.0, null, false)]
        public void IsTypeThicknessOutdated_ReappliesOnlyWhenTheExactTypeCanBeBuilt(
            bool fallback, double? wanted, double? current, bool expected)
        {
            Assert.Equal(expected, BimBuilder.IsTypeThicknessOutdated(fallback, wanted, current));
        }

        [Fact]
        public void WantedTypeThicknessMm_ReadsTerrainAndRampThickness()
        {
            var run = new Dictionary<string, object> { ["thickness"] = 0.15 };
            var ramp = new Dictionary<string, object> { ["runs"] = new List<object> { run } };

            Assert.Equal(200.0, BimBuilder.WantedTypeThicknessMm("toposolid", new Dictionary<string, object> { ["thickness_mm"] = 200.0 }, 1000.0));
            Assert.Equal(150.0, BimBuilder.WantedTypeThicknessMm("ramp", ramp, 1000.0).Value, 6);
            Assert.Null(BimBuilder.WantedTypeThicknessMm("ramp", new Dictionary<string, object>(), 1000.0));
            Assert.Null(BimBuilder.WantedTypeThicknessMm("floor", run, 1000.0));
        }
    }
}
