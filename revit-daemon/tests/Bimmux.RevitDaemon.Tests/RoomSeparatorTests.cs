using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public class RoomSeparatorTests
    {
        private static List<object> Pt(double x, double y, double z = 0.0) => new List<object> { x, y, z };

        [Fact]
        public void KindOrder_PlacesRoomSeparatorAt78StrictlyBeforeRoom()
        {
            Assert.Equal(78, SyncEngine.GetKindOrder("room_separator"));
            Assert.True(SyncEngine.GetKindOrder("wall") < SyncEngine.GetKindOrder("room_separator"));
            Assert.True(SyncEngine.GetKindOrder("room_separator") < SyncEngine.GetKindOrder("room"));
        }

        [Fact]
        public void SortElementsTopologically_OrdersRoomSeparatorBeforeRoom()
        {
            var elements = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "room/101", ["kind"] = "room" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "sep/1", ["kind"] = "room_separator" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "wall/1", ["kind"] = "wall" }
            };

            var sorted = SyncEngine.SortElementsTopologically(elements);
            var keys = sorted.Select(e => JsonCodec.GetString(e, "sync_key")).ToList();
            Assert.Equal(new[] { "wall/1", "sep/1", "room/101" }, keys);
        }

        [Fact]
        public void ExpandPullCategories_IncludesRoomSeparatorsInDefaultRoomsAndExplicitTokens()
        {
            var defaults = SyncEngine.ExpandPullCategories(null);
            Assert.Contains("RoomSeparators", defaults);
            Assert.Contains("Rooms", defaults);

            var withRooms = SyncEngine.ExpandPullCategories(new[] { "Rooms" });
            Assert.Contains("Rooms", withRooms);
            Assert.Contains("RoomSeparators", withRooms);

            var explicitOst = SyncEngine.ExpandPullCategories(new[] { "OST_RoomSeparationLines" });
            Assert.Contains("RoomSeparators", explicitOst);

            var explicitName = SyncEngine.ExpandPullCategories(new[] { "RoomSeparators" });
            Assert.Contains("RoomSeparators", explicitName);
        }

        [Fact]
        public void IsRoomSeparatorCompatible_RequiresModelCurveInRoomSeparationLinesCategory()
        {
            Assert.True(SyncEngine.IsRoomSeparatorCompatible(isModelCurve: true, isRoomSeparationLinesCategory: true));
            Assert.False(SyncEngine.IsRoomSeparatorCompatible(isModelCurve: false, isRoomSeparationLinesCategory: true));
            Assert.False(SyncEngine.IsRoomSeparatorCompatible(isModelCurve: true, isRoomSeparationLinesCategory: false));
            Assert.False(SyncEngine.IsRoomSeparatorCompatible(isModelCurve: false, isRoomSeparationLinesCategory: false));
        }

        [Fact]
        public void SelectRoomSeparatorPlanViewIndex_PrefersFloorPlanOverEngineeringAndCeilingAndIgnoresAreaPlan()
        {
            var candidates = new List<(string ViewTypeName, long LevelId)>
            {
                ("AreaPlan", 10L),
                ("CeilingPlan", 10L),
                ("EngineeringPlan", 10L),
                ("FloorPlan", 20L),
                ("FloorPlan", 10L)
            };

            Assert.Equal(4, BimBuilder.SelectRoomSeparatorPlanViewIndex(candidates, 10L));
            Assert.Equal(3, BimBuilder.SelectRoomSeparatorPlanViewIndex(candidates, 20L));
            Assert.Equal(-1, BimBuilder.SelectRoomSeparatorPlanViewIndex(candidates, 99L));

            var noFloorPlan = new List<(string ViewTypeName, long LevelId)>
            {
                ("AreaPlan", 10L),
                ("CeilingPlan", 10L),
                ("EngineeringPlan", 10L)
            };
            Assert.Equal(2, BimBuilder.SelectRoomSeparatorPlanViewIndex(noFloorPlan, 10L));

            var areaOnly = new List<(string ViewTypeName, long LevelId)>
            {
                ("AreaPlan", 10L)
            };
            Assert.Equal(-1, BimBuilder.SelectRoomSeparatorPlanViewIndex(areaOnly, 10L));
        }

        [Fact]
        public void CanUpdateRoomSeparatorCurveInPlace_ChecksPlaneElevationAndCurveKind()
        {
            Assert.True(BimBuilder.CanUpdateRoomSeparatorCurveInPlace(true, 10.0, 10.0, "line", "line"));
            Assert.True(BimBuilder.CanUpdateRoomSeparatorCurveInPlace(true, 10.0, 10.00005, "arc", "arc"));
            Assert.False(BimBuilder.CanUpdateRoomSeparatorCurveInPlace(true, 10.0, 20.0, "line", "line"));
            Assert.False(BimBuilder.CanUpdateRoomSeparatorCurveInPlace(true, 10.0, 10.0, "line", "arc"));
            Assert.False(BimBuilder.CanUpdateRoomSeparatorCurveInPlace(false, 10.0, 10.0, "line", "line"));
            Assert.False(BimBuilder.CanUpdateRoomSeparatorCurveInPlace(true, double.NaN, 10.0, "line", "line"));
        }

        [Fact]
        public void TryPlanRoomSeparatorCurve_AcceptsLineAndArcAndRejectsInvalidInputs()
        {
            var lineEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["curve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "line",
                    ["start"] = Pt(0.0, 0.0, 0.0),
                    ["end"] = Pt(3000.0, 0.0, 0.0)
                }
            };
            Assert.True(BimBuilder.TryPlanRoomSeparatorCurve(lineEl, out var cType, out var s, out var m, out var e, out var err));
            Assert.Equal("line", cType);
            Assert.Equal(0.0, s[0]);
            Assert.Equal(3000.0, e[0]);
            Assert.Null(m);
            Assert.Equal(string.Empty, err);

            var arcEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["curve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "arc",
                    ["start"] = Pt(0.0, 0.0, 0.0),
                    ["mid"] = Pt(1500.0, 500.0, 0.0),
                    ["end"] = Pt(3000.0, 0.0, 0.0)
                }
            };
            Assert.True(BimBuilder.TryPlanRoomSeparatorCurve(arcEl, out cType, out s, out m, out e, out err));
            Assert.Equal("arc", cType);
            Assert.NotNull(m);
            Assert.Equal(500.0, m[1]);

            var missingMidArc = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["curve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "arc",
                    ["start"] = Pt(0.0, 0.0, 0.0),
                    ["end"] = Pt(3000.0, 0.0, 0.0)
                }
            };
            Assert.False(BimBuilder.TryPlanRoomSeparatorCurve(missingMidArc, out _, out _, out _, out _, out err));
            Assert.Contains("mid", err, StringComparison.OrdinalIgnoreCase);

            var zeroLen = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["curve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "line",
                    ["start"] = Pt(100.0, 200.0, 0.0),
                    ["end"] = Pt(100.0, 200.0, 0.0)
                }
            };
            Assert.False(BimBuilder.TryPlanRoomSeparatorCurve(zeroLen, out _, out _, out _, out _, out err));
            Assert.Contains("zero", err, StringComparison.OrdinalIgnoreCase);

            var twoElemPts = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["curve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "line",
                    ["start"] = new List<object> { 0.0, 0.0 },
                    ["end"] = new List<object> { 1000.0, 0.0 }
                }
            };
            Assert.False(BimBuilder.TryPlanRoomSeparatorCurve(twoElemPts, out _, out _, out _, out _, out err));
            Assert.Contains("start", err, StringComparison.OrdinalIgnoreCase);

            var nurbs = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["curve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "nurbs",
                    ["start"] = Pt(0.0, 0.0, 0.0),
                    ["end"] = Pt(1000.0, 0.0, 0.0)
                }
            };
            Assert.False(BimBuilder.TryPlanRoomSeparatorCurve(nurbs, out _, out _, out _, out _, out err));
            Assert.Contains("unsupported", err, StringComparison.OrdinalIgnoreCase);
        }

        [Fact]
        public void SplitClosedArcIntoTwoRoomSeparatorArcs_ProducesTwoValid180DegreeArcs()
        {
            var arcs = SyncEngine.SplitClosedArcIntoTwoRoomSeparatorArcs(
                center: new[] { 1000.0, 2000.0, 0.0 },
                radius: 500.0,
                xAxis: new[] { 1.0, 0.0, 0.0 },
                yAxis: new[] { 0.0, 1.0, 0.0 });

            Assert.Equal(2, arcs.Count);
            foreach (var curve in arcs)
            {
                var el = new Dictionary<string, object>(StringComparer.Ordinal) { ["curve"] = curve };
                Assert.True(BimBuilder.TryPlanRoomSeparatorCurve(el, out var cType, out var s, out var m, out var e, out var err), err);
                Assert.Equal("arc", cType);
                Assert.NotNull(m);
                double chord = Math.Sqrt((e[0] - s[0]) * (e[0] - s[0]) + (e[1] - s[1]) * (e[1] - s[1]));
                Assert.Equal(1000.0, chord, 3);
            }

            // Degenerate zero radius returns empty
            Assert.Empty(SyncEngine.SplitClosedArcIntoTwoRoomSeparatorArcs(
                new[] { 0.0, 0.0, 0.0 }, 0.0, new[] { 1.0, 0.0, 0.0 }, new[] { 0.0, 1.0, 0.0 }));
        }

        [Fact]
        public void TessellatePolylineToRoomSeparatorLines_EmitsValidLineChordsAndSkipsTinySegments()
        {
            var pts = new List<double[]>
            {
                new[] { 0.0, 0.0, 0.0 },
                new[] { 0.0001, 0.0, 0.0 }, // duplicate/tiny -> skipped
                new[] { 1000.0, 250.0, 0.0 },
                new[] { 2000.0, 0.0, 0.0 }
            };
            var lines = SyncEngine.TessellatePolylineToRoomSeparatorLines(pts);
            Assert.Equal(2, lines.Count);
            foreach (var curve in lines)
            {
                var el = new Dictionary<string, object>(StringComparer.Ordinal) { ["curve"] = curve };
                Assert.True(BimBuilder.TryPlanRoomSeparatorCurve(el, out var cType, out _, out _, out _, out var err), err);
                Assert.Equal("line", cType);
            }
        }

        [Fact]
        public void BuildRoomSeparatorSegmentSyncKey_PreservesBaseOnSingleAndFirstAndSuffixesTail()
        {
            Assert.Equal("sep/1", SyncEngine.BuildRoomSeparatorSegmentSyncKey("sep/1", 0, 1));
            Assert.Equal("sep/1", SyncEngine.BuildRoomSeparatorSegmentSyncKey("sep/1", 0, 3));
            Assert.Equal("sep/1/seg/1", SyncEngine.BuildRoomSeparatorSegmentSyncKey("sep/1", 1, 3));
            Assert.Equal("sep/1/seg/2", SyncEngine.BuildRoomSeparatorSegmentSyncKey("sep/1", 2, 3));
        }

        [Fact]
        public void ResolveNearestLevelNameByElevationFt_PicksClosestLevel()
        {
            var levels = new List<(string Name, double ElevationFt)>
            {
                ("Level 1", 0.0),
                ("Level 2", 10.0),
                ("Level 3", 20.0)
            };

            Assert.Equal("Level 1", BimBuilder.ResolveNearestLevelNameByElevationFt(levels, 0.0));
            Assert.Equal("Level 2", BimBuilder.ResolveNearestLevelNameByElevationFt(levels, 9.8));
            Assert.Equal("Level 3", BimBuilder.ResolveNearestLevelNameByElevationFt(levels, 20.2));
            Assert.Equal(string.Empty, BimBuilder.ResolveNearestLevelNameByElevationFt(levels, double.NaN));
        }
    }
}
