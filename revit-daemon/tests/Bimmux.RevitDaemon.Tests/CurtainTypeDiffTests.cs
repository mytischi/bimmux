using System;
using System.Collections.Generic;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless pure-managed tests for ARC-235 (#103):
    /// - bimmux ownership marker detection for ElementTypes (ExtensibleStorage OriginOwner + Type Comments fallback)
    /// - CURTAIN_TYPE_DIFFERS warning on pre-existing unowned curtain wall, curtain panel, and mullion types
    /// - In-place update (zero warning) for bimmux-owned types
    /// - SYSTEM_TYPE_DIFFERS warning on pre-existing unowned compound wall/floor/roof/ceiling types
    /// Zero RevitAPI.dll runtime dependency.
    /// </summary>
    public class CurtainTypeDiffTests
    {
        [Fact]
        public void OwnershipMarker_RecognizesBimmuxCreatedAndRejectsUnownedOrAdoptedNative()
        {
            Assert.True(CurtainTypeDiffHelper.IsBimmuxOwnedType(ElementTracker.OriginOwnerBimmuxCreated));
            Assert.True(CurtainTypeDiffHelper.IsBimmuxOwnedType(null, BimBuilder.OwnTypeMark));
            Assert.True(CurtainTypeDiffHelper.IsBimmuxOwnedType(null, "Generated facade [bimmux:owned]"));

            Assert.False(CurtainTypeDiffHelper.IsBimmuxOwnedType(null, null));
            Assert.False(CurtainTypeDiffHelper.IsBimmuxOwnedType(null, "Project template type"));
            Assert.False(CurtainTypeDiffHelper.IsBimmuxOwnedType(ElementTracker.OriginOwnerAdoptedNative, "[bimmux:owned]"));
            Assert.False(CurtainTypeDiffHelper.IsBimmuxOwnedType(ElementTracker.OriginOwnerAdoptedNative, BimBuilder.OwnTypeMark));

            Assert.Equal("[bimmux:owned]", CurtainTypeDiffHelper.AppendOwnedTypeCommentToken(null));
            Assert.Equal("Note [bimmux:owned]", CurtainTypeDiffHelper.AppendOwnedTypeCommentToken("Note"));
            Assert.Equal("Note [bimmux:owned]", CurtainTypeDiffHelper.AppendOwnedTypeCommentToken("Note [bimmux:owned]"));
        }

        [Fact]
        public void UnownedCurtainWallType_WithMissingMullionsAnd25mmGlass_EmitsCurtainTypeDiffersWithoutMutating()
        {
            var actual = new CurtainWallTypeSnapshot
            {
                TypeName = "Curtain Wall 1",
                VerticalInteriorMullion = null,
                VerticalBorder1Mullion = null,
                VerticalBorder2Mullion = null,
                HorizontalInteriorMullion = null,
                HorizontalBorder1Mullion = null,
                HorizontalBorder2Mullion = null,
                DefaultPanelName = "Glazed",
                DefaultPanelFullName = "System Panel: Glazed",
                DefaultPanelThicknessMm = 25.0
            };

            var irCurtain = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["panel"] = "Glazed40",
                ["mullions"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["vertical"] = "M50x120",
                    ["horizontal"] = "M50x120",
                    ["left"] = "M50x120",
                    ["right"] = "M50x120",
                    ["bottom"] = "M50x120",
                    ["top"] = "M50x120"
                }
            };

            var eval = CurtainTypeDiffHelper.EvaluateCurtainWallType(
                "Curtain Wall 1",
                actual,
                irCurtain,
                expectedPanelThicknessMm: 40.0,
                isBimmuxOwned: false);

            Assert.Equal(ExistingTypeAction.WarnUnownedDiffers, eval.Action);
            Assert.Equal(CurtainTypeDiffHelper.CodeCurtainTypeDiffers, eval.WarningCode);
            Assert.NotNull(eval.Warning);
            Assert.Equal("CURTAIN_TYPE_DIFFERS", eval.Warning["code"]);
            Assert.Equal("curtain_wall", eval.Warning["type_kind"]);
            Assert.Equal("Curtain Wall 1", eval.Warning["type_name"]);

            string joined = string.Join(" | ", eval.Differences);
            Assert.Contains("v_interior (vertical)", joined);
            Assert.Contains("v_border1 (left)", joined);
            Assert.Contains("v_border2 (right)", joined);
            Assert.Contains("h_interior (horizontal)", joined);
            Assert.Contains("h_border1 (bottom)", joined);
            Assert.Contains("h_border2 (top)", joined);
            Assert.Contains("default panel: Revit='Glazed' vs IR='Glazed40'", joined);
            Assert.Contains("panel thickness: Revit=25.0 mm vs IR=40.0 mm", joined);
        }

        [Fact]
        public void OwnedCurtainWallType_WithStaleMullions_TriggersInPlaceUpdateWithZeroWarning()
        {
            var actual = new CurtainWallTypeSnapshot
            {
                TypeName = "Facade_CW",
                VerticalInteriorMullion = "M40x80",
                VerticalBorder1Mullion = "M40x80",
                VerticalBorder2Mullion = "M40x80",
                HorizontalInteriorMullion = null,
                HorizontalBorder1Mullion = null,
                HorizontalBorder2Mullion = null,
                DefaultPanelName = "Glazing40",
                DefaultPanelThicknessMm = 40.0
            };

            var irCurtain = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["panel"] = "Glazing40",
                ["mullions"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["vertical"] = "M50x120",
                    ["horizontal"] = "M50x120",
                    ["left"] = "M50x120",
                    ["right"] = "M50x120",
                    ["bottom"] = "M50x120",
                    ["top"] = "M50x120"
                }
            };

            var eval = CurtainTypeDiffHelper.EvaluateCurtainWallType(
                "Facade_CW",
                actual,
                irCurtain,
                expectedPanelThicknessMm: 40.0,
                isBimmuxOwned: true);

            Assert.Equal(ExistingTypeAction.UpdateOwnedInPlace, eval.Action);
            Assert.Null(eval.Warning);
            Assert.Null(eval.WarningCode);
            Assert.Equal(6, eval.Differences.Count);
        }

        [Fact]
        public void UnownedCurtainWallType_MatchingMullionsPanelAndGridLayout_EmitsZeroWarnings()
        {
            var actual = new CurtainWallTypeSnapshot
            {
                TypeName = "Storefront_Match",
                VerticalInteriorMullion = "M50x100",
                VerticalBorder1Mullion = "M50x100",
                VerticalBorder2Mullion = "M50x100",
                HorizontalInteriorMullion = "M50x100",
                HorizontalBorder1Mullion = "M50x100",
                HorizontalBorder2Mullion = "M50x100",
                DefaultPanelName = "Glazed40",
                DefaultPanelFullName = "System Panel: Glazed40",
                DefaultPanelThicknessMm = 40.4,
                VerticalGridLayout = 0,
                HorizontalGridLayout = 0
            };

            var irCurtain = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["panel"] = "System Panel: Glazed40",
                ["vertical_layout"] = "none",
                ["horizontal_layout"] = 0,
                ["mullions"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["vertical"] = "M50x100",
                    ["horizontal"] = "M50x100",
                    ["left"] = "M50x100",
                    ["right"] = "M50x100",
                    ["bottom"] = "M50x100",
                    ["top"] = "M50x100"
                }
            };

            var eval = CurtainTypeDiffHelper.EvaluateCurtainWallType(
                "Storefront_Match",
                actual,
                irCurtain,
                expectedPanelThicknessMm: 40.0,
                isBimmuxOwned: false);

            Assert.Equal(ExistingTypeAction.NoChange, eval.Action);
            Assert.Null(eval.Warning);
            Assert.Empty(eval.Differences);
        }

        [Fact]
        public void UnownedCurtainWallType_GridSpacingAndLayoutDiffer_EmitsCurtainTypeDiffers()
        {
            var actual = new CurtainWallTypeSnapshot
            {
                TypeName = "Grid_CW",
                DefaultPanelName = "Glazed",
                VerticalGridLayout = 1, // FixedDistance
                VerticalGridSpacingMm = 1500.0
            };

            var irCurtain = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["panel"] = "Glazed",
                ["vertical_layout"] = "none",
                ["vertical_spacing_mm"] = 1200.0
            };

            var eval = CurtainTypeDiffHelper.EvaluateCurtainWallType(
                "Grid_CW",
                actual,
                irCurtain,
                expectedPanelThicknessMm: null,
                isBimmuxOwned: false);

            Assert.Equal(ExistingTypeAction.WarnUnownedDiffers, eval.Action);
            Assert.Equal("CURTAIN_TYPE_DIFFERS", eval.WarningCode);
            string joined = string.Join(" | ", eval.Differences);
            Assert.Contains("vertical grid layout: Revit='FixedDistance' vs IR='None'", joined);
            Assert.Contains("vertical grid spacing: Revit=1500.0 mm vs IR=1200.0 mm", joined);
        }

        [Fact]
        public void UnownedCurtainPanelType_25mmVs40mm_EmitsCurtainTypeDiffers()
        {
            var actual = new CurtainPanelTypeSnapshot
            {
                TypeName = "Glazed",
                ThicknessMm = 25.0,
                OffsetMm = 0.0,
                MaterialName = "Clear Glass"
            };

            var irPanel = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "curtain_panel",
                ["name"] = "Glazed",
                ["thickness_mm"] = 40.0,
                ["material"] = "Triple Glazing"
            };

            var eval = CurtainTypeDiffHelper.EvaluateCurtainPanelType(
                "Glazed",
                actual,
                irPanel,
                isBimmuxOwned: false);

            Assert.Equal(ExistingTypeAction.WarnUnownedDiffers, eval.Action);
            Assert.Equal("CURTAIN_TYPE_DIFFERS", eval.WarningCode);
            Assert.NotNull(eval.Warning);
            Assert.Equal("curtain_panel", eval.Warning["type_kind"]);

            string joined = string.Join(" | ", eval.Differences);
            Assert.Contains("thickness: Revit=25.0 mm vs IR=40.0 mm", joined);
            Assert.Contains("material: Revit='Clear Glass' vs IR='Triple Glazing'", joined);
        }

        [Fact]
        public void OwnedCurtainPanelType_StaleThickness_UpdatesInPlaceWithZeroWarning()
        {
            var actual = new CurtainPanelTypeSnapshot
            {
                TypeName = "Glazed_Owned",
                ThicknessMm = 25.0,
                OffsetMm = 0.0,
                MaterialName = "Glass"
            };

            var irPanel = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "curtain_panel",
                ["name"] = "Glazed_Owned",
                ["thickness_mm"] = 40.0,
                ["material"] = "Glass"
            };

            var eval = CurtainTypeDiffHelper.EvaluateCurtainPanelType(
                "Glazed_Owned",
                actual,
                irPanel,
                isBimmuxOwned: true);

            Assert.Equal(ExistingTypeAction.UpdateOwnedInPlace, eval.Action);
            Assert.Null(eval.Warning);
            Assert.Single(eval.Differences);
            Assert.Contains("thickness: Revit=25.0 mm vs IR=40.0 mm", eval.Differences[0]);
        }

        [Fact]
        public void MullionType_UnownedDiffersAndOwnedUpdatesInPlace()
        {
            var actual = new MullionTypeSnapshot
            {
                TypeName = "M50x100",
                WidthMm = 50.0,
                DepthMm = 100.0,
                OffsetMm = 0.0,
                MaterialName = "Aluminum"
            };

            var irMullion = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "mullion",
                ["name"] = "M50x100",
                ["width_mm"] = 60.0,
                ["depth_mm"] = 150.0,
                ["material"] = "Aluminum"
            };

            var unownedEval = CurtainTypeDiffHelper.EvaluateMullionType("M50x100", actual, irMullion, isBimmuxOwned: false);
            Assert.Equal(ExistingTypeAction.WarnUnownedDiffers, unownedEval.Action);
            Assert.Equal("CURTAIN_TYPE_DIFFERS", unownedEval.WarningCode);
            Assert.Contains("width: Revit=50.0 mm vs IR=60.0 mm", unownedEval.Differences);
            Assert.Contains("depth: Revit=100.0 mm vs IR=150.0 mm", unownedEval.Differences);

            var ownedEval = CurtainTypeDiffHelper.EvaluateMullionType("M50x100", actual, irMullion, isBimmuxOwned: true);
            Assert.Equal(ExistingTypeAction.UpdateOwnedInPlace, ownedEval.Action);
            Assert.Null(ownedEval.Warning);
        }

        [Fact]
        public void CompoundWallAndFloorType_DifferingThicknessOrLayers_EmitsSystemTypeDiffers()
        {
            var actualWall = new CompoundSystemTypeSnapshot
            {
                Kind = "wall",
                TypeName = "Generic - 200mm",
                TotalThicknessMm = 200.0,
                LayerCount = 1,
                LayerThicknessesMm = new List<double> { 200.0 },
                LayerMaterials = new List<string> { "Concrete" }
            };

            var irWall = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "wall",
                ["name"] = "Generic - 200mm",
                ["layers"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["function"] = "structure", ["thickness_mm"] = 200.0, ["material"] = "Concrete" },
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["function"] = "thermal", ["thickness_mm"] = 100.0, ["material"] = "Insulation" }
                }
            };

            var wallEval = CurtainTypeDiffHelper.EvaluateCompoundSystemType("wall", "Generic - 200mm", actualWall, irWall, isBimmuxOwned: false);
            Assert.Equal(ExistingTypeAction.WarnUnownedDiffers, wallEval.Action);
            Assert.Equal(CurtainTypeDiffHelper.CodeSystemTypeDiffers, wallEval.WarningCode);
            Assert.NotNull(wallEval.Warning);
            Assert.Equal("SYSTEM_TYPE_DIFFERS", wallEval.Warning["code"]);
            Assert.Equal("wall", wallEval.Warning["type_kind"]);

            string wallJoined = string.Join(" | ", wallEval.Differences);
            Assert.Contains("total thickness: Revit=200.0 mm vs IR=300.0 mm", wallJoined);
            Assert.Contains("layer count: Revit=1 vs IR=2", wallJoined);

            // Floor type with thickness mismatch only
            var actualFloor = new CompoundSystemTypeSnapshot
            {
                Kind = "floor",
                TypeName = "Slab 150",
                TotalThicknessMm = 150.0,
                LayerCount = 1
            };
            var irFloor = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "floor",
                ["name"] = "Slab 150",
                ["thickness_mm"] = 220.0
            };

            var floorEval = CurtainTypeDiffHelper.EvaluateCompoundSystemType("floor", "Slab 150", actualFloor, irFloor, isBimmuxOwned: false);
            Assert.Equal(ExistingTypeAction.WarnUnownedDiffers, floorEval.Action);
            Assert.Equal("SYSTEM_TYPE_DIFFERS", floorEval.WarningCode);
            Assert.Contains("total thickness: Revit=150.0 mm vs IR=220.0 mm", floorEval.Differences);
        }

        [Fact]
        public void CompoundSystemType_MatchingThicknessAndLayers_EmitsZeroWarnings_AndOwnedUpdatesInPlace()
        {
            var actualMatching = new CompoundSystemTypeSnapshot
            {
                Kind = "wall",
                TypeName = "Wall_250",
                TotalThicknessMm = 250.5, // within 1.0 mm tolerance
                LayerCount = 2,
                LayerThicknessesMm = new List<double> { 200.5, 50.0 },
                LayerMaterials = new List<string> { "Concrete", "Plaster" }
            };

            var irMatching = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "wall",
                ["name"] = "Wall_250",
                ["layers"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["function"] = "structure", ["thickness_mm"] = 200.0, ["material"] = "Concrete" },
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["function"] = "finish2", ["thickness_mm"] = 50.0, ["material"] = "Plaster" }
                }
            };

            var matchEval = CurtainTypeDiffHelper.EvaluateCompoundSystemType("wall", "Wall_250", actualMatching, irMatching, isBimmuxOwned: false);
            Assert.Equal(ExistingTypeAction.NoChange, matchEval.Action);
            Assert.Null(matchEval.Warning);
            Assert.Empty(matchEval.Differences);

            // Owned wall with updated thickness -> UpdateOwnedInPlace, zero warnings
            var irUpdated = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "wall",
                ["name"] = "Wall_250",
                ["layers"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["function"] = "structure", ["thickness_mm"] = 220.0, ["material"] = "Concrete" },
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["function"] = "finish2", ["thickness_mm"] = 50.0, ["material"] = "Plaster" }
                }
            };

            var ownedEval = CurtainTypeDiffHelper.EvaluateCompoundSystemType("wall", "Wall_250", actualMatching, irUpdated, isBimmuxOwned: true);
            Assert.Equal(ExistingTypeAction.UpdateOwnedInPlace, ownedEval.Action);
            Assert.Null(ownedEval.Warning);
            Assert.NotEmpty(ownedEval.Differences);
        }
    }
}
