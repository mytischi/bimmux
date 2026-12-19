using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless unit tests for ARC-65 (IR v0.3 Pass-0 engine):
    /// - Post-order DAG sort for family_definitions[]
    /// - Canonical definition hashing &amp; rfa-cache path resolution
    /// - CompoundStructure shell-count and layer-function mapping
    /// - Tier 1 / Tier 3 family resolution policy planner
    /// </summary>
    public class Stage1Pass0FamiliesTests
    {
        [Fact]
        public void BimBuilder_SortFamilyDefinitionsTopologically_OrdersLeavesBeforeParents()
        {
            var defs = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["key"] = "bimcraft:proj/Window_Double",
                    ["depends_on"] = new List<object> { "bimcraft:proj/Sash", "bimcraft:proj/Frame" }
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["key"] = "bimcraft:proj/Sash",
                    ["depends_on"] = new List<object> { "bimcraft:proj/Handle" }
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["key"] = "bimcraft:proj/Handle"
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["key"] = "bimcraft:proj/Frame"
                }
            };

            var sorted = BimBuilder.SortFamilyDefinitionsTopologically(defs);
            var keys = sorted.Select(d => JsonCodec.GetString(d, "key")).ToList();

            Assert.True(keys.IndexOf("bimcraft:proj/Handle") < keys.IndexOf("bimcraft:proj/Sash"));
            Assert.True(keys.IndexOf("bimcraft:proj/Sash") < keys.IndexOf("bimcraft:proj/Window_Double"));
            Assert.True(keys.IndexOf("bimcraft:proj/Frame") < keys.IndexOf("bimcraft:proj/Window_Double"));
        }

        [Fact]
        public void BimBuilder_ComputeFamilyDefinitionHash_StableAndDetectsTypeAndSymbolChanges()
        {
            var defA = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["key"] = "bimcraft:p/Single_Door",
                ["name"] = "Single Door",
                ["category"] = "OST_Doors",
                ["hosting"] = "wall_opening",
                ["types"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["key"] = "900x2100",
                        ["name"] = "900 x 2100",
                        ["values"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["Width"] = 900.0, ["Height"] = 2100.0 }
                    }
                }
            };
            var defB = JsonCodec.DeserializeObject(JsonCodec.Serialize(defA));
            defB["source_meta"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["exported_at"] = "2026-12-19T14:00:00Z" };

            string hA = BimBuilder.ComputeFamilyDefinitionHash(defA);
            string hB = BimBuilder.ComputeFamilyDefinitionHash(defB);
            Assert.Equal(64, hA.Length);
            Assert.Equal(hA, hB);

            var defC = JsonCodec.DeserializeObject(JsonCodec.Serialize(defA));
            defC["symbols_2d"] = new List<object>
            {
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "line",
                    ["start"] = new List<object> { 0.0, 0.0 },
                    ["end"] = new List<object> { 0.0, 900.0 }
                }
            };
            Assert.NotEqual(hA, BimBuilder.ComputeFamilyDefinitionHash(defC));

            string cachePath = BimBuilder.ResolveRfaCachePath("2026", hA, Path.Combine("X:", "rfa-cache"));
            Assert.Equal(Path.Combine("X:", "rfa-cache", "2026", hA.Substring(0, 24) + ".rfa"), cachePath);
        }

        [Fact]
        public void BimBuilder_CompoundStructureHelpers_MapCoreShellsAndFunctionsAccurately()
        {
            var wallLayers = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["function"] = "finish", ["thickness_mm"] = 100.0 },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["function"] = "thermal", ["thickness_mm"] = 50.0 },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["function"] = "structure", ["thickness_mm"] = 140.0 },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["function"] = "finish", ["thickness_mm"] = 10.0 }
            };

            BimBuilder.ComputeCompoundShellCounts(wallLayers, out int extShell, out int intShell);
            Assert.Equal(2, extShell);
            Assert.Equal(1, intShell);

            Assert.Equal("Finish1", BimBuilder.MapLayerFunctionName("finish", isExteriorSide: true));
            Assert.Equal("Finish2", BimBuilder.MapLayerFunctionName("finish", isExteriorSide: false));
            Assert.Equal("ThermalAir", BimBuilder.MapLayerFunctionName("thermal", isExteriorSide: true));
            Assert.Equal("Membrane", BimBuilder.MapLayerFunctionName("membrane", isExteriorSide: false));
            Assert.Equal("Structure", BimBuilder.MapLayerFunctionName("structure", isExteriorSide: false));
        }

        [Fact]
        public void BimBuilder_PlanFamilyResolutionTier_FollowsTier1ToTier3Cascade()
        {
            var defaultDef = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["key"] = "bimcraft:p/Door",
                ["resolve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["policy"] = new List<object> { "library", "baked" }
                }
            };

            Assert.Equal("library_loaded", BimBuilder.PlanFamilyResolutionTier(defaultDef, loadedInDoc: true, libraryFileExists: true, hasCachedRfa: true));
            Assert.Equal("library_file", BimBuilder.PlanFamilyResolutionTier(defaultDef, loadedInDoc: false, libraryFileExists: true, hasCachedRfa: true));
            Assert.Equal("cached_rfa", BimBuilder.PlanFamilyResolutionTier(defaultDef, loadedInDoc: false, libraryFileExists: false, hasCachedRfa: true));
            Assert.Equal("compile_tier3", BimBuilder.PlanFamilyResolutionTier(defaultDef, loadedInDoc: false, libraryFileExists: false, hasCachedRfa: false));

            // Strict library-only policy never falls back to Tier 3 compilation
            var libraryOnlyDef = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["key"] = "bimcraft:p/DoorStrict",
                ["resolve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["policy"] = new List<object> { "library" }
                }
            };
            Assert.Equal("unresolved", BimBuilder.PlanFamilyResolutionTier(libraryOnlyDef, loadedInDoc: false, libraryFileExists: false, hasCachedRfa: true));
        }

        [Fact]
        public void BimBuilder_ResolveLibraryTypePolicy_EnforcesMatchOnlyDuplicateMissingAndSyncParams()
        {
            // match_only: never duplicate, never overwrite params
            Assert.Equal((false, false), BimBuilder.ResolveLibraryTypePolicy("match_only", typeExists: false, overwriteTypeParams: true));
            Assert.Equal((false, false), BimBuilder.ResolveLibraryTypePolicy("match_only", typeExists: true, overwriteTypeParams: true));

            // duplicate_missing (default): duplicate when missing & write params; existing writes only when overwriteTypeParams=true
            Assert.Equal((true, true), BimBuilder.ResolveLibraryTypePolicy("duplicate_missing", typeExists: false, overwriteTypeParams: false));
            Assert.Equal((false, false), BimBuilder.ResolveLibraryTypePolicy("duplicate_missing", typeExists: true, overwriteTypeParams: false));
            Assert.Equal((false, true), BimBuilder.ResolveLibraryTypePolicy("duplicate_missing", typeExists: true, overwriteTypeParams: true));
            Assert.Equal((true, true), BimBuilder.ResolveLibraryTypePolicy(null, typeExists: false, overwriteTypeParams: false));

            // sync_params: duplicate missing AND sync mapped params on existing types
            Assert.Equal((true, true), BimBuilder.ResolveLibraryTypePolicy("sync_params", typeExists: false, overwriteTypeParams: false));
            Assert.Equal((false, true), BimBuilder.ResolveLibraryTypePolicy("sync_params", typeExists: true, overwriteTypeParams: false));
        }
    }
}
