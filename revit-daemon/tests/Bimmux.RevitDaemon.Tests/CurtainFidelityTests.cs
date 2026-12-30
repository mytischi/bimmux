using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless pure-managed tests for ARC-239 &amp; ARC-242 (#111):
    /// - Per-segment mullion overrides (interior + border mullions)
    /// - Removed interior grid segments and merged_cells expansion
    /// - Per-node mullion join overrides and geometric join detection
    /// - Preserving existing cell panels when curtain.panels is omitted on update
    /// - Canonical pulled curtain spec determinism (pull -&gt; plan yields noop)
    /// - Pulled curtain system_types (wall, mullion, curtain_panel) and materials
    /// </summary>
    public class CurtainFidelityTests
    {
        [Fact]
        public void ResolveMullionTypeOverrides_NormalizesBorderAndInteriorSides()
        {
            var spec = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["mullion_types"] = new List<object>
                {
                    new Dictionary<string, object> { ["column"] = 0, ["row"] = 0, ["side"] = "left", ["type"] = "Mullion_Corner_L" },
                    new Dictionary<string, object> { ["column"] = 1, ["row"] = 1, ["side"] = "right", ["type"] = "Mullion_Corner_L" },
                    new Dictionary<string, object> { ["column"] = 0, ["row"] = 0, ["side"] = "right", ["type"] = "Mullion_Rect_50x150" },
                    new Dictionary<string, object> { ["column"] = 1, ["row"] = 1, ["side"] = "top", ["type"] = "Mullion_Corner_L" },
                    new Dictionary<string, object> { ["column"] = 5, ["row"] = 0, ["side"] = "left", ["type"] = "Mullion_Corner_L" }
                }
            };

            var invalid = new List<string>();
            var overrides = CurtainFidelityHelper.ResolveMullionTypeOverrides(spec, colCount: 2, rowCount: 2, invalid);

            Assert.Single(invalid);
            Assert.Equal("Mullion_Corner_L", overrides[(false, 0, 0)]); // left border
            Assert.Equal("Mullion_Corner_L", overrides[(false, 2, 1)]); // right border
            Assert.Equal("Mullion_Rect_50x150", overrides[(false, 1, 0)]); // interior vertical line 1 via col 0 right
            Assert.Equal("Mullion_Corner_L", overrides[(true, 2, 1)]); // top border
        }

        [Fact]
        public void ResolveRemovedGridSegments_CombinesExplicitSegmentsAndMergedCellsDeterministically()
        {
            var spec = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["removed_grid_segments"] = new List<object>
                {
                    new Dictionary<string, object> { ["axis"] = "v", ["line_index"] = 0, ["segment_index"] = 0 },
                    new Dictionary<string, object> { ["axis"] = "u", ["line_index"] = 9, ["segment_index"] = 0 }
                },
                ["merged_cells"] = new List<object>
                {
                    new Dictionary<string, object> { ["column"] = 1, ["row"] = 0, ["col_span"] = 2, ["row_span"] = 2 }
                }
            };

            var invalid = new List<string>();
            var resolved = CurtainFidelityHelper.ResolveRemovedGridSegments(spec, colCount: 3, rowCount: 2, invalid);

            Assert.Single(invalid);
            // Merged 2x2 starting at (1,0) removes:
            // - horizontal (u): line 0 seg 1, line 0 seg 2
            // - vertical (v): line 1 seg 0, line 1 seg 1
            // Plus explicit v line 0 seg 0 => 5 segments total, ordered u before v.
            Assert.Equal(5, resolved.Count);
            Assert.Equal((true, 0, 1), resolved[0]);
            Assert.Equal((true, 0, 2), resolved[1]);
            Assert.Equal((false, 0, 0), resolved[2]);
            Assert.Equal((false, 1, 0), resolved[3]);
            Assert.Equal((false, 1, 1), resolved[4]);
        }

        [Fact]
        public void ShouldSyncCellPanels_PreservesExistingPanelsWhenPanelsKeyIsOmitted()
        {
            var specWithoutPanels = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["columns"] = new List<object> { 1000.0, 1000.0 },
                ["rows"] = new List<object> { 1500.0, 1500.0 }
            };
            Assert.False(CurtainFidelityHelper.ShouldSyncCellPanels(specWithoutPanels));

            var specWithNullPanels = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["columns"] = new List<object> { 1000.0 },
                ["rows"] = new List<object> { 3000.0 },
                ["panels"] = null
            };
            Assert.False(CurtainFidelityHelper.ShouldSyncCellPanels(specWithNullPanels));

            var specWithExplicitPanels = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["columns"] = new List<object> { 1000.0 },
                ["rows"] = new List<object> { 3000.0 },
                ["panels"] = new List<object>
                {
                    new Dictionary<string, object> { ["column"] = 0, ["row"] = 0, ["type"] = "Empty" }
                }
            };
            Assert.True(CurtainFidelityHelper.ShouldSyncCellPanels(specWithExplicitPanels));
        }

        [Fact]
        public void ResolveMullionJoinOverrides_AndDetectNodeContinuousDirection_WorkAccurately()
        {
            var spec = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["mullion_joins"] = new List<object>
                {
                    new Dictionary<string, object> { ["u_index"] = 1, ["v_index"] = 1, ["continuous"] = "horizontal" },
                    new Dictionary<string, object> { ["u_index"] = 0, ["v_index"] = 0, ["continuous"] = "vertical" },
                    new Dictionary<string, object> { ["u_index"] = 5, ["v_index"] = 0, ["continuous"] = "horizontal" }
                }
            };

            var invalid = new List<string>();
            var joins = CurtainFidelityHelper.ResolveMullionJoinOverrides(spec, colCount: 2, rowCount: 2, invalid);
            Assert.Single(invalid);
            Assert.Equal("horizontal", joins[(1, 1)]);
            Assert.Equal("vertical", joins[(0, 0)]);

            // Vertical continuous at node (3.0, 5.0): vertical runs 0..5..10, horizontal stops at 2.92..3.08.
            string detectedVert = CurtainFidelityHelper.DetectNodeContinuousDirection(
                nodeAlongFt: 3.0,
                nodeZFt: 5.0,
                verticalMullions: new[] { (0.0, 5.0, 0.16), (5.0, 10.0, 0.16) },
                horizontalMullions: new[] { (0.0, 2.92, 0.16), (3.08, 6.0, 0.16) });
            Assert.Equal("vertical", detectedVert);

            // Horizontal continuous at node (3.0, 5.0): horizontal runs 0..3..6, vertical stops at 4.92..5.08.
            string detectedHoriz = CurtainFidelityHelper.DetectNodeContinuousDirection(
                nodeAlongFt: 3.0,
                nodeZFt: 5.0,
                verticalMullions: new[] { (0.0, 4.92, 0.16), (5.08, 10.0, 0.16) },
                horizontalMullions: new[] { (0.0, 3.0, 0.16), (3.0, 6.0, 0.16) });
            Assert.Equal("horizontal", detectedHoriz);
        }

        [Fact]
        public void BuildCanonicalPulledCurtainSpec_IsDeterministicAndPlanNoopStable()
        {
            var defaultSlots = new Dictionary<string, string>(StringComparer.Ordinal)
            {
                ["left"] = "Mullion_Rect_50x150",
                ["right"] = "Mullion_Rect_50x150",
                ["bottom"] = "Mullion_Rect_50x150",
                ["top"] = "Mullion_Rect_50x150",
                ["vertical"] = "Mullion_Rect_50x150",
                ["horizontal"] = "Mullion_Rect_50x150"
            };

            var presentA = new List<(bool, int, int, string)>
            {
                // Left border overridden at row 0
                (false, 0, 0, "Mullion_Corner_L"),
                (false, 0, 1, "Mullion_Rect_50x150"),
                // Interior vertical: seg 0 skipped, seg 1 default
                (false, 1, 1, "Mullion_Rect_50x150"),
                // Right border
                (false, 2, 0, "Mullion_Rect_50x150"),
                (false, 2, 1, "Mullion_Corner_L"),
                // Horizontal lines (bottom col 1 removed mullion -> missing)
                (true, 0, 0, "Mullion_Rect_50x150"),
                (true, 1, 0, "Mullion_Rect_50x150"),
                (true, 1, 1, "Mullion_Rect_50x150"),
                (true, 2, 0, "Mullion_Rect_50x150"),
                (true, 2, 1, "Mullion_Rect_50x150")
            };
            var presentB = Enumerable.Reverse(presentA).ToList();

            var panelsA = new List<(int, int, string, string)>
            {
                (0, 0, "Panel_Glass", "System Panel: Panel_Glass"),
                (0, 1, "Empty", "Empty System Panel: Empty"),
                (1, 1, "Panel_Solid", "System Panel: Panel_Solid")
            };
            var panelsB = Enumerable.Reverse(panelsA).ToList();

            var skipped = new[] { (false, 0, 0) }; // v line 0 seg 0
            var joins = new[] { (1, 1, "horizontal"), (0, 0, "vertical") };

            var specA = CurtainFidelityHelper.BuildCanonicalPulledCurtainSpec(
                new[] { 1000.0, 1000.0 },
                new[] { 1500.0, 1500.0 },
                "Panel_Glass",
                "System Panel: Panel_Glass",
                "vertical",
                defaultSlots,
                skipped,
                presentA,
                panelsA,
                joins);

            var specB = CurtainFidelityHelper.BuildCanonicalPulledCurtainSpec(
                new[] { 1000.0, 1000.0 },
                new[] { 1500.0, 1500.0 },
                "Panel_Glass",
                "System Panel: Panel_Glass",
                "vertical",
                defaultSlots,
                skipped,
                presentB,
                panelsB,
                joins.Reverse());

            var elA = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "cw/facade_01",
                ["kind"] = "wall",
                ["type_name"] = "CW_Standard",
                ["level"] = "Level 1",
                ["height"] = 3000.0,
                ["curtain"] = specA
            };
            var elB = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "cw/facade_01",
                ["kind"] = "wall",
                ["type_name"] = "CW_Standard",
                ["level"] = "Level 1",
                ["height"] = 3000.0,
                ["curtain"] = specB
            };

            var hashA = ElementTracker.ComputeHashes(elA);
            var hashB = ElementTracker.ComputeHashes(elB);
            Assert.Equal(hashA.Encoded, hashB.Encoded);
            Assert.Equal("noop", SyncEngine.PlanActionForTracked(hashA.Encoded, elB, hashB, false));

            // Verify expected canonical sub-arrays
            var mt = Assert.IsType<List<object>>(specA["mullion_types"]);
            Assert.Equal(2, mt.Count);
            var rm = Assert.IsType<List<object>>(specA["remove_mullions"]);
            Assert.Single(rm); // only bottom col 1 (skipped v seg 0 is NOT duplicated here)
            var rgs = Assert.IsType<List<object>>(specA["removed_grid_segments"]);
            Assert.Single(rgs);
            var pans = Assert.IsType<List<object>>(specA["panels"]);
            Assert.Equal(2, pans.Count); // Empty at (0,1) and Panel_Solid at (1,1)
            var mj = Assert.IsType<List<object>>(specA["mullion_joins"]);
            Assert.Single(mj); // only (1,1) horizontal differs from default vertical
        }

        [Fact]
        public void RegisterPulledCurtainSystemTypesAndMaterials_DeduplicatesAndSkipsEmptyPanel()
        {
            var outSysTypes = new List<object>();
            var seenSysKeys = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var outMats = new List<object>();
            var seenMatKeys = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            Assert.True(CurtainFidelityHelper.TryRegisterPulledMullionSystemType(
                new MullionTypeSnapshot { TypeName = "Mullion_Rect_50x150", WidthMm = 50.0, DepthMm = 150.0, OffsetMm = 0.0, MaterialName = "Aluminum" },
                outSysTypes, seenSysKeys));
            Assert.False(CurtainFidelityHelper.TryRegisterPulledMullionSystemType(
                new MullionTypeSnapshot { TypeName = "mullion_rect_50x150", WidthMm = 50.0, DepthMm = 150.0 },
                outSysTypes, seenSysKeys));

            Assert.True(CurtainFidelityHelper.TryRegisterPulledPanelSystemType(
                new CurtainPanelTypeSnapshot { TypeName = "Panel_Glass", ThicknessMm = 24.0, OffsetMm = 0.0, MaterialName = "Glass" },
                outSysTypes, seenSysKeys));
            Assert.False(CurtainFidelityHelper.TryRegisterPulledPanelSystemType(
                new CurtainPanelTypeSnapshot { TypeName = "Empty System Panel: Empty" },
                outSysTypes, seenSysKeys));

            Assert.True(CurtainFidelityHelper.TryRegisterPulledCurtainWallSystemType(
                new CurtainWallTypeSnapshot
                {
                    TypeName = "CW_Standard",
                    VerticalInteriorMullion = "Mullion_Rect_50x150",
                    HorizontalInteriorMullion = "Mullion_Rect_50x150",
                    VerticalBorder1Mullion = "Mullion_Corner_L",
                    VerticalBorder2Mullion = "Mullion_Corner_L",
                    HorizontalBorder1Mullion = "Mullion_Rect_50x150",
                    HorizontalBorder2Mullion = "Mullion_Rect_50x150",
                    DefaultPanelName = "Panel_Glass",
                    ContinuousJoinCondition = "vertical"
                },
                outSysTypes, seenSysKeys));

            Assert.True(CurtainFidelityHelper.TryRegisterPulledMaterial(
                new PulledCurtainMaterialSpec { Name = "Aluminum", ColorRgb = new[] { 190, 195, 200 }, Transparency = 0 },
                outMats, seenMatKeys));
            Assert.True(CurtainFidelityHelper.TryRegisterPulledMaterial(
                new PulledCurtainMaterialSpec { Name = "Glass", ColorRgb = new[] { 180, 220, 240 }, Transparency = 75 },
                outMats, seenMatKeys));
            Assert.False(CurtainFidelityHelper.TryRegisterPulledMaterial(
                new PulledCurtainMaterialSpec { Name = "aluminum" },
                outMats, seenMatKeys));

            Assert.Equal(3, outSysTypes.Count);
            Assert.Equal(2, outMats.Count);
        }

        [Fact]
        public void AssignPanelsToMergedComponents_LShapedPanelNeverStealsAdjacentUnmergedCell()
        {
            // 2x2 grid: L-shaped component {(0,0), (1,0), (1,1)} + separate 1x1 cell (0,1).
            // Removed segments: vertical line 0 seg 0 (between (0,0) and (1,0)) + horizontal line 0 seg 1 (between (1,0) and (1,1)).
            var skipped = new[] { (false, 0, 0), (true, 0, 1) };
            var components = CurtainFidelityHelper.ComputeMergedCellComponents(colCount: 2, rowCount: 2, skipped);
            Assert.Equal(2, components.Count);

            var vBounds = new[] { 0.0, 3.0, 6.0 };
            var uBounds = new[] { 0.0, 5.0, 10.0 };

            // L-shaped panel's axis-aligned bbox [0.1..5.9] x [0.1..9.9] encloses cell (0,1) too!
            var lPanel = ("L_Panel", (double?)0.1, (double?)5.9, (double?)0.1, (double?)9.9, (double?)3.0, (double?)0.1);
            var cell01Panel = ("Door_Curtain_1", (double?)0.1, (double?)2.9, (double?)5.1, (double?)9.9, (double?)1.5, (double?)5.1);

            // Order 1: L-shaped panel visited FIRST (previously stole (0,1)!).
            var map1 = CurtainFidelityHelper.AssignPanelsToMergedComponents(
                2, 2, vBounds, uBounds, components, new[] { lPanel, cell01Panel });
            Assert.Equal("L_Panel", map1[(0, 0)]);
            Assert.Equal("L_Panel", map1[(1, 0)]);
            Assert.Equal("L_Panel", map1[(1, 1)]);
            Assert.Equal("Door_Curtain_1", map1[(0, 1)]);

            // Order 2: 1x1 panel visited FIRST.
            var map2 = CurtainFidelityHelper.AssignPanelsToMergedComponents(
                2, 2, vBounds, uBounds, components, new[] { cell01Panel, lPanel });
            Assert.Equal("L_Panel", map2[(0, 0)]);
            Assert.Equal("L_Panel", map2[(1, 0)]);
            Assert.Equal("L_Panel", map2[(1, 1)]);
            Assert.Equal("Door_Curtain_1", map2[(0, 1)]);

            // Order 3: Empty panel (no bbox, origin only) in (0,1) + L-shaped solid panel with bbox.
            var empty01 = ("Empty_01", (double?)null, (double?)null, (double?)null, (double?)null, (double?)1.5, (double?)5.0);
            var map3 = CurtainFidelityHelper.AssignPanelsToMergedComponents(
                2, 2, vBounds, uBounds, components, new[] { lPanel, empty01 });
            Assert.Equal("L_Panel", map3[(0, 0)]);
            Assert.Equal("L_Panel", map3[(1, 0)]);
            Assert.Equal("L_Panel", map3[(1, 1)]);
            Assert.Equal("Empty_01", map3[(0, 1)]);
        }

        [Fact]
        public void PlanCellPanelUpdates_DeduplicatesMergedPanelsAndHonorsNonAnchorOverride()
        {
            // Merged panel 101 spans (0,0) and (1,0); panel 102 is in (0,1); door 103 is in (1,1).
            var entries = new[]
            {
                (PanelId: 101L, Column: 0, Row: 0, IsInsert: false),
                (PanelId: 101L, Column: 1, Row: 0, IsInsert: false),
                (PanelId: 102L, Column: 0, Row: 1, IsInsert: false),
                (PanelId: 103L, Column: 1, Row: 1, IsInsert: true)
            };

            // Override targets non-anchor cell (1,0) of merged panel 101!
            var wanted = new Dictionary<(int, int), string>
            {
                [(1, 0)] = "Empty",
                [(9, 9)] = "Panel_Solid"
            };

            var (updates, unmatched) = CurtainFidelityHelper.PlanCellPanelUpdates(
                entries, wanted, defaultType: "Panel_Glass", hasDefaultType: true);

            // Exactly ONE update per distinct non-insert panel (never mutating panel 101 twice!).
            Assert.Equal(2, updates.Count);
            Assert.Equal((101L, "Empty"), updates[0]);
            Assert.Equal((102L, "Panel_Glass"), updates[1]);
            Assert.Single(unmatched);
            Assert.Equal((9, 9), unmatched[0]);
        }
    }
}
