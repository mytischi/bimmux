using System;
using System.Collections.Generic;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public class RoofSlopeTests
    {
        [Fact]
        public void ResolveEdgeSlopes_GableRoof_PreservesNonSlopingEndsAndSlopingEaves()
        {
            var el = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["slope_deg"] = 30.0,
                ["edge_slopes"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["defines_slope"] = true, ["slope_deg"] = 30.0 },
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["defines_slope"] = false },
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["defines_slope"] = true, ["slope_deg"] = 30.0 },
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["defines_slope"] = false }
                }
            };

            var resolved = RoofSlopeHelper.ResolveEdgeSlopes(el, 4);
            Assert.Equal(4, resolved.Count);
            Assert.True(resolved[0].DefinesSlope);
            Assert.Equal(30.0, resolved[0].SlopeDeg, 6);
            Assert.Equal(Math.Tan(30.0 * Math.PI / 180.0), resolved[0].SlopeTan, 6);
            Assert.False(resolved[1].DefinesSlope);
            Assert.Equal(0.0, resolved[1].SlopeTan, 6);
            Assert.True(resolved[2].DefinesSlope);
            Assert.Equal(30.0, resolved[2].SlopeDeg, 6);
            Assert.False(resolved[3].DefinesSlope);
        }

        [Fact]
        public void ResolveEdgeSlopes_UniformHipFallback_UsesScalarSlopeDeg()
        {
            var el = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["slope_deg"] = 28.5
            };

            var resolved = RoofSlopeHelper.ResolveEdgeSlopes(el, 4);
            Assert.Equal(4, resolved.Count);
            foreach (var edge in resolved)
            {
                Assert.True(edge.DefinesSlope);
                Assert.Equal(28.5, edge.SlopeDeg, 6);
            }
        }

        [Fact]
        public void ResolveEdgeSlopes_ShedRoof_OnlySingleEdgeDefinesSlope()
        {
            var el = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["edge_slopes"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["defines_slope"] = true, ["slope_deg"] = 15.0 },
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["defines_slope"] = false },
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["defines_slope"] = false },
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["defines_slope"] = false }
                }
            };

            var resolved = RoofSlopeHelper.ResolveEdgeSlopes(el, 4);
            Assert.Equal(4, resolved.Count);
            Assert.True(resolved[0].DefinesSlope);
            Assert.Equal(15.0, resolved[0].SlopeDeg, 6);
            Assert.False(resolved[1].DefinesSlope);
            Assert.False(resolved[2].DefinesSlope);
            Assert.False(resolved[3].DefinesSlope);
        }

        [Fact]
        public void ResolveEdgeSlopes_MixedSlopes_InheritsScalarWhenItemSlopeOmitted()
        {
            var el = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["slope_deg"] = 30.0,
                ["edge_slopes"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["defines_slope"] = true },
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["defines_slope"] = true, ["slope_deg"] = 45.0 },
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["defines_slope"] = true, ["slope_deg"] = 22.5 },
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["defines_slope"] = false }
                }
            };

            var resolved = RoofSlopeHelper.ResolveEdgeSlopes(el, 4);
            Assert.Equal(4, resolved.Count);
            Assert.True(resolved[0].DefinesSlope);
            Assert.Equal(30.0, resolved[0].SlopeDeg, 6);
            Assert.True(resolved[1].DefinesSlope);
            Assert.Equal(45.0, resolved[1].SlopeDeg, 6);
            Assert.True(resolved[2].DefinesSlope);
            Assert.Equal(22.5, resolved[2].SlopeDeg, 6);
            Assert.False(resolved[3].DefinesSlope);
        }

        [Fact]
        public void MatchCurvesToBoundaryEdges_HandlesReorderedAndFlippedRevitCurves()
        {
            // 8000x6000 mm rectangle in feet (~26.247 x 19.685 ft)
            double w = 8000.0 / 304.8;
            double d = 6000.0 / 304.8;
            var boundary = new List<RoofEdgeSegment2d>
            {
                RoofEdgeSegment2d.FromEndpoints(0, 0, w, 0), // 0: bottom eave
                RoofEdgeSegment2d.FromEndpoints(w, 0, w, d), // 1: right gable
                RoofEdgeSegment2d.FromEndpoints(w, d, 0, d), // 2: top eave
                RoofEdgeSegment2d.FromEndpoints(0, d, 0, 0)  // 3: left gable
            };

            // Revit returns curves rotated and with two curves direction-reversed
            var revitCreated = new List<RoofEdgeSegment2d>
            {
                RoofEdgeSegment2d.FromEndpoints(0, d, w, d), // matches 2 (flipped)
                RoofEdgeSegment2d.FromEndpoints(0, 0, 0, d), // matches 3 (flipped)
                RoofEdgeSegment2d.FromEndpoints(0, 0, w, 0), // matches 0
                RoofEdgeSegment2d.FromEndpoints(w, 0, w, d)  // matches 1
            };

            var matched = RoofSlopeHelper.MatchCurvesToBoundaryEdges(revitCreated, boundary);
            Assert.Equal(new[] { 2, 3, 0, 1 }, matched);

            // Verify slopes assigned via matched indices never assign slope to gable edges 1 and 3
            var edgeSlopes = new List<RoofEdgeSlope>
            {
                new RoofEdgeSlope(true, 30.0),
                RoofEdgeSlope.Gable,
                new RoofEdgeSlope(true, 30.0),
                RoofEdgeSlope.Gable
            };
            Assert.True(edgeSlopes[matched[0]].DefinesSlope);
            Assert.False(edgeSlopes[matched[1]].DefinesSlope);
            Assert.True(edgeSlopes[matched[2]].DefinesSlope);
            Assert.False(edgeSlopes[matched[3]].DefinesSlope);
        }

        [Fact]
        public void SummarizePulledEdgeSlopes_DistinguishesFlatHipGableShedAndMixed()
        {
            // Flat
            var flat = RoofSlopeHelper.SummarizePulledEdgeSlopes(new[]
            {
                RoofEdgeSlope.Gable,
                RoofEdgeSlope.Gable,
                RoofEdgeSlope.Gable,
                RoofEdgeSlope.Gable
            });
            Assert.Null(flat.ScalarSlopeDeg);
            Assert.Null(flat.EdgeSlopesField);

            // Uniform hip -> scalar slope_deg only (backward-compatible)
            var hip = RoofSlopeHelper.SummarizePulledEdgeSlopes(new[]
            {
                new RoofEdgeSlope(true, 30.0),
                new RoofEdgeSlope(true, 30.0),
                new RoofEdgeSlope(true, 30.0),
                new RoofEdgeSlope(true, 30.0)
            });
            Assert.Equal(30.0, hip.ScalarSlopeDeg);
            Assert.Null(hip.EdgeSlopesField);

            // Gable -> emits both scalar slope_deg and edge_slopes
            var gable = RoofSlopeHelper.SummarizePulledEdgeSlopes(new[]
            {
                new RoofEdgeSlope(true, 30.0),
                RoofEdgeSlope.Gable,
                new RoofEdgeSlope(true, 30.0),
                RoofEdgeSlope.Gable
            });
            Assert.Equal(30.0, gable.ScalarSlopeDeg);
            Assert.NotNull(gable.EdgeSlopesField);
            Assert.Equal(4, gable.EdgeSlopesField.Count);
            Assert.Equal(true, gable.EdgeSlopesField[0]["defines_slope"]);
            Assert.Equal(30.0, gable.EdgeSlopesField[0]["slope_deg"]);
            Assert.Equal(false, gable.EdgeSlopesField[1]["defines_slope"]);
            Assert.False(gable.EdgeSlopesField[1].ContainsKey("slope_deg"));

            // Mixed slopes -> emits edge_slopes with distinct slope_deg values
            var mixed = RoofSlopeHelper.SummarizePulledEdgeSlopes(new[]
            {
                new RoofEdgeSlope(true, 25.0),
                new RoofEdgeSlope(true, 40.0),
                new RoofEdgeSlope(true, 25.0),
                new RoofEdgeSlope(true, 40.0)
            });
            Assert.Equal(25.0, mixed.ScalarSlopeDeg);
            Assert.NotNull(mixed.EdgeSlopesField);
            Assert.Equal(40.0, mixed.EdgeSlopesField[1]["slope_deg"]);
        }
    }
}
