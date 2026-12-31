using System;
using System.Collections.Generic;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public class FamilyCategoryMappingTests
    {
        [Theory]
        [InlineData("OST_Stairs")]
        [InlineData("OST_StairsRuns")]
        [InlineData("OST_StairsLandings")]
        [InlineData("OST_Walls")]
        [InlineData("OST_Floors")]
        [InlineData("OST_Roofs")]
        [InlineData("OST_Ceilings")]
        [InlineData("OST_Ramps")]
        [InlineData("OST_StairsRailing")]
        [InlineData("OST_Railings")]
        [InlineData("OST_Toposolid")]
        [InlineData("OST_Rooms")]
        [InlineData("OST_Areas")]
        [InlineData("OST_CurtainWallMullions")]
        [InlineData("OST_PipeCurves")]
        [InlineData("OST_DuctCurves")]
        public void NonAssignableSystemCategories_ReportFallbackToGenericModel(string category)
        {
            var check = FamilyCategoryHelper.CheckLoadableFamilyCategory(category);

            Assert.False(check.IsAssignable);
            Assert.Equal(category, check.RequestedCategory);
            Assert.Equal("OST_GenericModel", check.FallbackCategory);
            Assert.False(string.IsNullOrWhiteSpace(check.Reason));
            Assert.False(string.IsNullOrWhiteSpace(check.Recommendation));
        }

        [Fact]
        public void StairsCategory_RecommendsNativeKindStair()
        {
            var check = FamilyCategoryHelper.CheckLoadableFamilyCategory("ost_stairs");

            Assert.False(check.IsAssignable);
            Assert.Equal("OST_GenericModel", check.FallbackCategory);
            Assert.Contains("kind: \"stair\"", check.Recommendation, StringComparison.OrdinalIgnoreCase);

            var warn = FamilyCategoryHelper.BuildCategoryNotAssignableWarning(
                "src/Stair_Flight_Fam",
                "Stair_Flight_Fam",
                check,
                "plan_family_category");

            Assert.Equal("FAMILY_CATEGORY_NOT_ASSIGNABLE", warn["code"]);
            Assert.Equal("warning", warn["severity"]);
            Assert.Equal("Stair_Flight_Fam", warn["family"]);
            Assert.Equal("ost_stairs", warn["requested_category"]);
            Assert.Equal("OST_GenericModel", warn["fallback_category"]);
            Assert.Contains("kind: \"stair\"", Convert.ToString(warn["recommendation"]));
            Assert.Contains("OST_GenericModel", Convert.ToString(warn["message"]));
            Assert.Contains("Stair_Flight_Fam", Convert.ToString(warn["message"]));
        }

        [Theory]
        [InlineData("OST_Columns")]
        [InlineData("OST_StructuralColumns")]
        [InlineData("OST_MechanicalEquipment")]
        [InlineData("OST_Furniture")]
        [InlineData("OST_Casework")]
        [InlineData("OST_PlumbingFixtures")]
        [InlineData("OST_SpecialityEquipment")]
        [InlineData("OST_Planting")]
        [InlineData("OST_Site")]
        [InlineData("OST_Entourage")]
        [InlineData("OST_LightingFixtures")]
        [InlineData("OST_ElectricalEquipment")]
        [InlineData("OST_ElectricalFixtures")]
        [InlineData("OST_Doors")]
        [InlineData("OST_Windows")]
        [InlineData("OST_GenericModel")]
        [InlineData("")]
        [InlineData(null)]
        public void LoadableCategories_AreAssignable(string category)
        {
            var check = FamilyCategoryHelper.CheckLoadableFamilyCategory(category);

            Assert.True(check.IsAssignable);
            Assert.Null(check.FallbackCategory);
        }

        [Fact]
        public void RuntimeFallbackWarning_IncludesErrorDetailAndStructuredFields()
        {
            var warn = FamilyCategoryHelper.BuildRuntimeCategoryFallbackWarning(
                "src/Custom_Item",
                "Custom_Item",
                "OST_CustomUnknown",
                "Category cannot be set on this family",
                "apply_family_category");

            Assert.Equal("FAMILY_CATEGORY_NOT_ASSIGNABLE", warn["code"]);
            Assert.Equal("warning", warn["severity"]);
            Assert.Equal("apply_family_category", warn["source"]);
            Assert.Equal("src/Custom_Item", warn["sync_key"]);
            Assert.Equal("Custom_Item", warn["family"]);
            Assert.Equal("OST_CustomUnknown", warn["requested_category"]);
            Assert.Equal("OST_GenericModel", warn["fallback_category"]);
            Assert.Contains("Category cannot be set on this family", Convert.ToString(warn["message"]));
        }
    }
}
