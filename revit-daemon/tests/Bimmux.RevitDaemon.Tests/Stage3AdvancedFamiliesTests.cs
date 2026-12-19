using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public class Stage3AdvancedFamiliesTests
    {
        [Fact]
        public void ProvenanceGuard_BlocksImportedMeshOverNativeOrTier2_AllowsOverTier3OrNew()
        {
            var rvtImportMeshDef = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["key"] = "bimcraft:p/Imported_Pump",
                ["name"] = "Imported Pump",
                ["category"] = "OST_MechanicalEquipment",
                ["provenance"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source_format"] = "rvt_import",
                    ["has_mesh_only"] = true
                },
                ["baked"] = new Dictionary<string, object>(StringComparer.Ordinal)
            };

            // 1. Existing untracked native Revit .rfa -> MUST BLOCK
            Assert.True(BimBuilder.ShouldBlockProvenanceOverwrite(rvtImportMeshDef, existingFamilyLoaded: true, existingTrackedHash: null, out var reason1));
            Assert.Contains("native untracked", reason1, StringComparison.OrdinalIgnoreCase);

            // 2. Existing bimmux Tier-2 parametric .rfa -> MUST BLOCK
            Assert.True(BimBuilder.ShouldBlockProvenanceOverwrite(rvtImportMeshDef, existingFamilyLoaded: true, existingTrackedHash: "tier2:abcdef1234", out var reason2));
            Assert.Contains("parametric", reason2, StringComparison.OrdinalIgnoreCase);

            // 3. Existing bimmux Tier-3 baked mesh -> ALLOWED to replace
            Assert.False(BimBuilder.ShouldBlockProvenanceOverwrite(rvtImportMeshDef, existingFamilyLoaded: true, existingTrackedHash: "tier3:abcdef1234", out _));

            // 4. Not yet loaded in Revit -> ALLOWED
            Assert.False(BimBuilder.ShouldBlockProvenanceOverwrite(rvtImportMeshDef, existingFamilyLoaded: false, existingTrackedHash: null, out _));

            // 5. Genuine parametric incoming family -> ALLOWED even over native
            var paramDef = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["key"] = "bimcraft:p/Single_Door",
                ["provenance"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source_format"] = "bimcraft",
                    ["has_mesh_only"] = false
                },
                ["parametric"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["forms"] = new List<object> { new Dictionary<string, object> { ["id"] = "form_0" } }
                }
            };
            Assert.False(BimBuilder.ShouldBlockProvenanceOverwrite(paramDef, existingFamilyLoaded: true, existingTrackedHash: null, out _));
        }

        [Fact]
        public void UniqueIdAdoption_ExtractsAndEnforcesSafetyGuards()
        {
            var elWithNestedRevitUid = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "studio/wall/01",
                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["unique_id"] = "7a8b9c0d-1111-2222-3333-444455556666-0001002a"
                }
            };
            Assert.Equal("7a8b9c0d-1111-2222-3333-444455556666-0001002a", SyncEngine.ExtractAdoptionUniqueId(elWithNestedRevitUid));

            var elWithDirectUid = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "studio/wall/02",
                ["revit_unique_id"] = "direct-uid-002"
            };
            Assert.Equal("direct-uid-002", SyncEngine.ExtractAdoptionUniqueId(elWithDirectUid));

            // Safe adoption passes ONLY when untracked, unique_id present & alive, unclaimed, and category matches
            Assert.True(SyncEngine.CanAdoptElementByUniqueId(false, "uid-1", true, false, true));
            Assert.False(SyncEngine.CanAdoptElementByUniqueId(true, "uid-1", true, false, true));
            Assert.False(SyncEngine.CanAdoptElementByUniqueId(false, "", true, false, true));
            Assert.False(SyncEngine.CanAdoptElementByUniqueId(false, "uid-1", false, false, true));
            Assert.False(SyncEngine.CanAdoptElementByUniqueId(false, "uid-1", true, true, true));
            Assert.False(SyncEngine.CanAdoptElementByUniqueId(false, "uid-1", true, false, false));
        }

        [Fact]
        public void ResolutionTier_DetectsAdaptiveAndNestedConnectorFamilies()
        {
            var adaptiveDef = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["key"] = "adp_panel",
                ["adaptive"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["placement_points"] = new List<object>
                    {
                        new Dictionary<string, object> { ["id"] = "p1", ["number"] = 1, ["position"] = new List<object> { 0.0, 0.0, 0.0 } }
                    }
                }
            };
            Assert.Equal("compile_adaptive", BimBuilder.PlanFamilyResolutionTier(adaptiveDef, false, false, false));

            var nestedOnlyDef = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["key"] = "cab_assy",
                ["nested_instances"] = new List<object>
                {
                    new Dictionary<string, object> { ["family_ref"] = "shared_handle", ["type_name"] = "Std" }
                }
            };
            Assert.Equal("compile_tier2", BimBuilder.PlanFamilyResolutionTier(nestedOnlyDef, false, false, false));

            var connOnlyDef = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["key"] = "mep_sconce",
                ["connectors"] = new List<object>
                {
                    new Dictionary<string, object> { ["kind"] = "power" }
                }
            };
            Assert.Equal("compile_tier2", BimBuilder.PlanFamilyResolutionTier(connOnlyDef, false, false, false));
        }

        [Fact]
        public void AdaptiveAndFaceTemplateCandidates_IncludeRussianAndEnglishMetric_NeverImperial()
        {
            var adpCandidates = BimBuilder.FindFamilyTemplateCandidatesForCategory(
                "OST_GenericModel", "adaptive", "2026", @"C:\ProgramData\Autodesk\RVT 2026\Family Templates\Russian", null, @"C:\ProgramData");
            Assert.Contains(adpCandidates, p => p.EndsWith("Метрическая система, адаптивная типовая модель.rft", StringComparison.OrdinalIgnoreCase));
            Assert.Contains(adpCandidates, p => p.EndsWith("Metric Generic Model Adaptive.rft", StringComparison.OrdinalIgnoreCase));
            Assert.DoesNotContain(adpCandidates, p => p.IndexOf("Imperial", StringComparison.OrdinalIgnoreCase) >= 0);

            var faceCandidates = BimBuilder.FindFamilyTemplateCandidatesForCategory(
                "OST_LightingFixtures", "face_based", "2026", @"C:\ProgramData\Autodesk\RVT 2026\Family Templates\Russian", null, @"C:\ProgramData");
            Assert.Contains(faceCandidates, p => p.EndsWith("Метрическая система, типовая модель на основе грани.rft", StringComparison.OrdinalIgnoreCase));
            Assert.Contains(faceCandidates, p => p.EndsWith("Metric Generic Model face based.rft", StringComparison.OrdinalIgnoreCase));
        }

        [Fact]
        public void TrackedHashMatching_HandlesTierPrefixedAndBareHashes()
        {
            string h = "0123456789abcdef0123456789abcdef";
            Assert.True(BimBuilder.DoesTrackedFamilyHashMatch(h, h));
            Assert.True(BimBuilder.DoesTrackedFamilyHashMatch("tier2:" + h, h));
            Assert.True(BimBuilder.DoesTrackedFamilyHashMatch("tier3:" + h, h));
            Assert.False(BimBuilder.DoesTrackedFamilyHashMatch("tier2:deadbeef", h));
        }

        [Fact]
        public void FormulaReferencesAnyParameter_DetectsInstanceParamsInHelperExpressions()
        {
            var known = new List<string> { "Width", "Handle Length", "Handle Depth" };
            var instSet = new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "Handle Length", "Handle Depth" };

            var astInst = ParametricFormulaEngine.Parse("-Handle Length / 2", known);
            Assert.True(ParametricFormulaEngine.ReferencesAnyParameter(astInst, instSet));

            var astNested = ParametricFormulaEngine.Parse("min(Width, Handle Depth + 10)", known);
            Assert.True(ParametricFormulaEngine.ReferencesAnyParameter(astNested, instSet));

            var astTypeOnly = ParametricFormulaEngine.Parse("Width / 4 + 25", known);
            Assert.False(ParametricFormulaEngine.ReferencesAnyParameter(astTypeOnly, instSet));
        }
    }
}
