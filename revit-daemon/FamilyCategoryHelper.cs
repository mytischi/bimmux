using System;
using System.Collections.Generic;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Result of validating whether a requested Revit BuiltInCategory can be assigned to a loadable .rfa family.
    /// </summary>
    internal sealed class LoadableFamilyCategoryCheck
    {
        public bool IsAssignable { get; set; }
        public string RequestedCategory { get; set; }
        public string FallbackCategory { get; set; }
        public string Reason { get; set; }
        public string Recommendation { get; set; }
    }

    /// <summary>
    /// Pure-managed validation table for Revit system-only categories that the Revit API refuses to assign
    /// to loadable .rfa families (ARC-254). Zero RevitAPI runtime dependencies so every rule executes
    /// directly in headless xUnit tests.
    /// </summary>
    internal static class FamilyCategoryHelper
    {
        internal const string CodeFamilyCategoryNotAssignable = "FAMILY_CATEGORY_NOT_ASSIGNABLE";
        internal const string FallbackGenericModel = "OST_GenericModel";

        private sealed class NonAssignableInfo
        {
            public string Reason { get; }
            public string Recommendation { get; }

            public NonAssignableInfo(string reason, string recommendation)
            {
                Reason = reason;
                Recommendation = recommendation;
            }
        }

        private static readonly Dictionary<string, NonAssignableInfo> NonAssignableCategories =
            new Dictionary<string, NonAssignableInfo>(StringComparer.OrdinalIgnoreCase)
            {
                ["OST_Stairs"] = new NonAssignableInfo(
                    "Revit Stairs is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"stair\" for straight/standard flights, or accept OST_GenericModel for custom sculptural stair geometry."),
                ["OST_StairsRuns"] = new NonAssignableInfo(
                    "Revit Stair Runs is a system family subcategory and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"stair\" for straight/standard flights, or accept OST_GenericModel for custom stair geometry."),
                ["OST_StairsLandings"] = new NonAssignableInfo(
                    "Revit Stair Landings is a system family subcategory and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"stair\" for straight/standard flights, or accept OST_GenericModel for custom stair landings."),
                ["OST_StairsStringerCarriage"] = new NonAssignableInfo(
                    "Revit Stair Supports is a system family subcategory and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"stair\" for straight/standard flights, or accept OST_GenericModel for custom stringers."),
                ["OST_Walls"] = new NonAssignableInfo(
                    "Revit Walls is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"wall\" for walls, or keep OST_GenericModel for custom wall-like components."),
                ["OST_StackedWalls"] = new NonAssignableInfo(
                    "Revit Stacked Walls is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"wall\" for walls, or keep OST_GenericModel for custom wall-like components."),
                ["OST_Floors"] = new NonAssignableInfo(
                    "Revit Floors is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"floor\" for floor slabs, or keep OST_GenericModel for custom slab components."),
                ["OST_FloorOpening"] = new NonAssignableInfo(
                    "Revit Floor Openings is a system category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"opening\" hosted on a floor, or keep OST_GenericModel."),
                ["OST_Roofs"] = new NonAssignableInfo(
                    "Revit Roofs is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"roof\" for roofs, or keep OST_GenericModel for custom roof components."),
                ["OST_RoofSoffit"] = new NonAssignableInfo(
                    "Revit Roof Soffits is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"roof\" or \"ceiling\", or keep OST_GenericModel."),
                ["OST_Fascia"] = new NonAssignableInfo(
                    "Revit Fascias is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use OST_ProfileFamilies for sweep profiles or keep OST_GenericModel."),
                ["OST_Gutter"] = new NonAssignableInfo(
                    "Revit Gutters is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use OST_ProfileFamilies for sweep profiles or keep OST_GenericModel."),
                ["OST_Ceilings"] = new NonAssignableInfo(
                    "Revit Ceilings is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"ceiling\" for ceilings, or keep OST_GenericModel for custom ceiling elements."),
                ["OST_Ramps"] = new NonAssignableInfo(
                    "Revit Ramps is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"ramp\" for ramps, or keep OST_GenericModel for custom ramp geometry."),
                ["OST_StairsRailing"] = new NonAssignableInfo(
                    "Revit Railings is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"railing\" for railings, or keep OST_GenericModel for custom balustrade components."),
                ["OST_Railings"] = new NonAssignableInfo(
                    "Revit Railings is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"railing\" for railings, or keep OST_GenericModel for custom balustrade components."),
                ["OST_RailingHandRail"] = new NonAssignableInfo(
                    "Revit Handrails is a system family subcategory and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"railing\" for railings, or OST_ProfileFamilies for custom rail profiles."),
                ["OST_RailingTopRail"] = new NonAssignableInfo(
                    "Revit Top Rails is a system family subcategory and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"railing\" for railings, or OST_ProfileFamilies for custom rail profiles."),
                ["OST_Toposolid"] = new NonAssignableInfo(
                    "Revit Toposolid is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"toposolid\" for terrain, or keep OST_GenericModel for custom site solids."),
                ["OST_Topography"] = new NonAssignableInfo(
                    "Revit Topography is a system category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"toposolid\" for terrain, or keep OST_GenericModel for custom site solids."),
                ["OST_BuildingPad"] = new NonAssignableInfo(
                    "Revit Building Pads is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"floor\" or \"toposolid\", or keep OST_GenericModel."),
                ["OST_Rooms"] = new NonAssignableInfo(
                    "Revit Rooms is a spatial system category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"room\" for spatial rooms."),
                ["OST_Areas"] = new NonAssignableInfo(
                    "Revit Areas is a spatial system category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"area\" for spatial areas."),
                ["OST_MEPSpaces"] = new NonAssignableInfo(
                    "Revit MEP Spaces is a spatial system category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"room\" or \"area\" for spatial elements."),
                ["OST_CurtainWallMullions"] = new NonAssignableInfo(
                    "Revit Curtain Wall Mullions is a system category and cannot be assigned to a standard loadable .rfa family.",
                    "Use native curtain wall system_types (kind: \"mullion\") or OST_ProfileFamilies for custom mullion profiles."),
                ["OST_CurtainGrids"] = new NonAssignableInfo(
                    "Revit Curtain Grids is a system category and cannot be assigned to a loadable .rfa family.",
                    "Use native curtain wall definitions on kind: \"wall\"."),
                ["OST_Levels"] = new NonAssignableInfo(
                    "Revit Levels is a datum system category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"level\" for levels."),
                ["OST_Grids"] = new NonAssignableInfo(
                    "Revit Grids is a datum system category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"grid\" for grids."),
                ["OST_ShaftOpening"] = new NonAssignableInfo(
                    "Revit Shaft Openings is a system category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"opening\" for floor/shaft openings."),
                ["OST_SiteProperty"] = new NonAssignableInfo(
                    "Revit Property Lines is a system category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"property_line\" for site boundaries."),
                ["OST_PipeCurves"] = new NonAssignableInfo(
                    "Revit Pipes is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"pipe\", or OST_PipeFitting / OST_PlumbingFixtures for loadable components."),
                ["OST_FlexPipeCurves"] = new NonAssignableInfo(
                    "Revit Flex Pipes is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"pipe\", or OST_PipeFitting for loadable components."),
                ["OST_DuctCurves"] = new NonAssignableInfo(
                    "Revit Ducts is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"duct\", or OST_DuctFitting / OST_DuctTerminal for loadable components."),
                ["OST_FlexDuctCurves"] = new NonAssignableInfo(
                    "Revit Flex Ducts is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"duct\", or OST_DuctFitting / OST_DuctTerminal for loadable components."),
                ["OST_CableTray"] = new NonAssignableInfo(
                    "Revit Cable Trays is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"cable_tray\", or OST_ElectricalEquipment for loadable components."),
                ["OST_Conduit"] = new NonAssignableInfo(
                    "Revit Conduits is a system family category and cannot be assigned to a loadable .rfa family.",
                    "Use native kind: \"conduit\", or OST_ElectricalFixtures for loadable components.")
            };

        internal static LoadableFamilyCategoryCheck CheckLoadableFamilyCategory(string requestedCategory)
        {
            string trimmed = (requestedCategory ?? string.Empty).Trim();
            if (string.IsNullOrEmpty(trimmed) ||
                string.Equals(trimmed, FallbackGenericModel, StringComparison.OrdinalIgnoreCase))
            {
                return new LoadableFamilyCategoryCheck
                {
                    IsAssignable = true,
                    RequestedCategory = string.IsNullOrEmpty(trimmed) ? FallbackGenericModel : trimmed
                };
            }

            if (NonAssignableCategories.TryGetValue(trimmed, out var info))
            {
                return new LoadableFamilyCategoryCheck
                {
                    IsAssignable = false,
                    RequestedCategory = trimmed,
                    FallbackCategory = FallbackGenericModel,
                    Reason = info.Reason,
                    Recommendation = info.Recommendation
                };
            }

            return new LoadableFamilyCategoryCheck
            {
                IsAssignable = true,
                RequestedCategory = trimmed
            };
        }

        internal static Dictionary<string, object> BuildCategoryNotAssignableWarning(
            string syncKey,
            string familyName,
            LoadableFamilyCategoryCheck check,
            string source = "family_category",
            string runtimeError = null)
        {
            string reqCat = check?.RequestedCategory ?? string.Empty;
            string fbCat = string.IsNullOrWhiteSpace(check?.FallbackCategory)
                ? FallbackGenericModel
                : check.FallbackCategory;
            string fam = string.IsNullOrWhiteSpace(familyName) ? (syncKey ?? string.Empty) : familyName;
            string recommendation = string.IsNullOrWhiteSpace(check?.Recommendation)
                ? $"Use a loadable Revit family category or accept '{fbCat}'."
                : check.Recommendation;
            string reasonPart = !string.IsNullOrWhiteSpace(check?.Reason)
                ? check.Reason
                : $"Revit API rejected category '{reqCat}' for a loadable .rfa family.";
            string errorSuffix = !string.IsNullOrWhiteSpace(runtimeError)
                ? $" ({runtimeError.Trim()})"
                : string.Empty;

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = string.IsNullOrWhiteSpace(source) ? "family_category" : source,
                ["severity"] = "warning",
                ["code"] = CodeFamilyCategoryNotAssignable,
                ["sync_key"] = syncKey ?? string.Empty,
                ["family"] = fam,
                ["requested_category"] = reqCat,
                ["fallback_category"] = fbCat,
                ["recommendation"] = recommendation,
                ["hint"] = recommendation,
                ["message"] = $"Cannot assign category '{reqCat}' to loadable family '{fam}'; falling back to '{fbCat}'. {reasonPart}{errorSuffix}"
            };
        }

        internal static Dictionary<string, object> BuildRuntimeCategoryFallbackWarning(
            string syncKey,
            string familyName,
            string requestedCategory,
            string runtimeError = null,
            string source = "family_category")
        {
            var check = CheckLoadableFamilyCategory(requestedCategory);
            if (check.IsAssignable)
            {
                check = new LoadableFamilyCategoryCheck
                {
                    IsAssignable = false,
                    RequestedCategory = (requestedCategory ?? string.Empty).Trim(),
                    FallbackCategory = FallbackGenericModel,
                    Reason = $"Revit API rejected category '{(requestedCategory ?? string.Empty).Trim()}' for a loadable .rfa family.",
                    Recommendation = "Verify the category is supported by loadable Revit .rfa families, or use OST_GenericModel."
                };
            }
            return BuildCategoryNotAssignableWarning(syncKey, familyName, check, source, runtimeError);
        }
    }
}
