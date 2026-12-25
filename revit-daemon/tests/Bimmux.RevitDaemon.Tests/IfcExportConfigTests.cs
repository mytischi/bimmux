using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Text;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless unit tests for pure-managed IFC export configuration loading,
    /// option precedence merging, file validation, and streaming STEP verification.
    /// </summary>
    public class IfcExportConfigTests : IDisposable
    {
        private readonly string _tempDir;

        public IfcExportConfigTests()
        {
            _tempDir = Path.Combine(Path.GetTempPath(), "bimmux_ifc_tests_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(_tempDir);
        }

        public void Dispose()
        {
            try { Directory.Delete(_tempDir, recursive: true); } catch { }
        }

        private string WriteTempFile(string relPath, string content, bool utf8Bom = false)
        {
            string full = Path.GetFullPath(Path.Combine(_tempDir, relPath));
            string dir = Path.GetDirectoryName(full);
            if (!string.IsNullOrEmpty(dir))
                Directory.CreateDirectory(dir);
            File.WriteAllText(full, content, new UTF8Encoding(utf8Bom));
            return full;
        }

        [Fact]
        public void ResolvePlan_PlainRevitConfig_AppliesDirectPropsOptionsAndSkipsDocBoundIds()
        {
            string psetsPath = WriteTempFile("psets/custom.txt",
                "# Comment\nPropertySet:\tCustomSet_Main\tI\tIfcWall\n\tMyParam\tText\tMyParam\n",
                utf8Bom: true);

            string cfgJson = @"{
                ""Name"": ""Standard IFC4RV"",
                ""IFCVersion"": 25,
                ""ExchangeRequirement"": 0,
                ""IFCFileType"": 0,
                ""ActivePhaseId"": 42,
                ""ActiveViewId"": 99,
                ""SpaceBoundaries"": 2,
                ""SplitWallsAndColumns"": true,
                ""IncludeSteelElements"": true,
                ""ProjectAddress"": { ""UpdateProjectInformation"": false, ""AssignAddressToBuilding"": true },
                ""ClassificationSettings"": { ""ClassificationName"": ""Uniformat"", ""ClassificationEditionDate"": ""\/Date(1781395200000)\/"" },
                ""Export2DElements"": true,
                ""ExportLinkedFiles"": 1,
                ""VisibleElementsOfCurrentView"": true,
                ""ExportRoomsInView"": true,
                ""ExportInternalRevitPropertySets"": false,
                ""ExportIFCCommonPropertySets"": true,
                ""ExportBaseQuantities"": true,
                ""ExportUserDefinedPsets"": true,
                ""ExportUserDefinedPsetsFileName"": ""psets/custom.txt"",
                ""UseTypePropertiesInInstacePSets"": true,
                ""TessellationLevelOfDetail"": 0.5,
                ""SitePlacement"": 2,
                ""SelectedSite"": ""Site A"",
                ""StoreIFCGUID"": true,
                ""UseVisibleRevitNameAsEntityName"": false,
                ""UnknownExtraB"": 123,
                ""UnknownExtraA"": ""ignored""
            }";
            string cfgPath = WriteTempFile("setup.json", cfgJson);

            var ifcCfg = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["enabled"] = true,
                ["configuration"] = "setup.json"
            };

            var planEn = IfcExportConfig.ResolveIfcExportPlan(ifcCfg, _tempDir, CultureInfo.GetCultureInfo("en-US"));

            Assert.Equal(cfgPath, planEn.ConfigurationPath);
            Assert.Equal(psetsPath, planEn.PropertySetsPath);
            Assert.Equal("configuration", planEn.PropertySetsSource);
            Assert.Equal(new[] { "CustomSet_Main" }, planEn.PropertySetNames);
            Assert.False(planEn.VersionFromPreset);
            Assert.Equal(25, planEn.VersionEnumInt);
            Assert.Equal("IFC4RV", planEn.VersionDisplayName);
            Assert.Equal(2, planEn.SpaceBoundaryLevel);
            Assert.True(planEn.SplitWallsAndColumns);
            Assert.True(planEn.ExportBaseQuantities);
            Assert.True(planEn.VisibleElementsOfCurrentView);
            Assert.Equal(42L, planEn.ActivePhaseId);
            Assert.Equal(99L, planEn.ActiveViewId);
            Assert.Equal("Site A", planEn.SelectedSite);

            // Document-bound IDs/site are held separately for live Document validation, never raw-added
            Assert.False(planEn.Options.ContainsKey("ActivePhaseId"));
            Assert.False(planEn.Options.ContainsKey("ActiveViewId"));
            Assert.False(planEn.Options.ContainsKey("SelectedSite"));

            Assert.Equal("Standard IFC4RV", planEn.Options["ConfigName"]);
            Assert.Equal("Architecture", planEn.Options["ExchangeRequirement"]);
            Assert.Equal("Ifc", planEn.Options["IFCFileType"]);
            Assert.Equal("ExportAsSeparate", planEn.Options["ExportLinkedFiles"]);
            Assert.Equal("Project", planEn.Options["SitePlacement"]);
            Assert.Equal("True", planEn.Options["ExportBaseQuantities"]);
            Assert.Equal("True", planEn.Options["ExportUserDefinedPsets"]);
            Assert.Equal(psetsPath, planEn.Options["ExportUserDefinedPsetsFileName"]);
            Assert.Equal("True", planEn.Options["UseTypePropertiesInInstacePSets"]);
            Assert.Equal("0.5", planEn.Options["TessellationLevelOfDetail"]);
            // IFC4RV disables steel elements just like Revit IFCExportConfiguration.UpdateOptions
            Assert.Equal("false", planEn.Options["IncludeSteelElements"]);
            Assert.Contains("\"AssignAddressToBuilding\":true", planEn.Options["ProjectAddress"]);
            Assert.Contains("\"ClassificationName\":\"Uniformat\"", planEn.Options["ClassificationSettings"]);

            // Unknown keys are listed once in sorted order
            Assert.Equal(new[] { "UnknownExtraA", "UnknownExtraB" }, planEn.UnknownConfigKeys);

            // Verify locale-matching TessellationLevelOfDetail formatting for comma-decimal locales (Revit OptionsUtil.GetNamedDoubleOption)
            var planRu = IfcExportConfig.ResolveIfcExportPlan(ifcCfg, _tempDir, CultureInfo.GetCultureInfo("ru-RU"));
            Assert.Equal("0,5", planRu.Options["TessellationLevelOfDetail"]);
        }

        [Fact]
        public void ResolvePlan_WrappedConfig_UnwrapsActiveIndexAndListsUnknownKeysOnce()
        {
            string psetsPath = WriteTempFile("sets.txt", "PropertySet:\tSet_One\tI\tIfcSite\n\tP1\tText\tP1\n");
            string inner = @"{
                ""IFCVersion"": 23,
                ""ExportUserDefinedPsets"": true,
                ""ExportUserDefinedPsetsFileName"": ""C:\\nonexistent\\old_sets.txt"",
                ""UseTypePropertiesInInstacePSets"": true,
                ""CoordinateBase"": ""0"",
                ""ProjectSite"": ""Default Site""
            }";
            string wrapped = JsonCodec.Serialize(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["Version"] = 1,
                ["ActiveExportConfigIndex"] = 0,
                ["ExportConfigs"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["Name"] = "Default",
                        ["IfcConfig"] = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["ProductName"] = "revit",
                            ["RevitSettingsJson"] = inner
                        }
                    }
                }
            });
            WriteTempFile("wrapped.json", wrapped);

            var ifcCfg = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["enabled"] = true,
                ["configuration"] = "wrapped.json",
                ["property_sets"] = "sets.txt"
            };

            var plan = IfcExportConfig.ResolveIfcExportPlan(ifcCfg, _tempDir, CultureInfo.InvariantCulture);

            Assert.Equal(23, plan.VersionEnumInt);
            Assert.Equal("IFC4", plan.VersionDisplayName);
            Assert.Equal(psetsPath, plan.PropertySetsPath);
            Assert.Equal("property_sets", plan.PropertySetsSource);
            Assert.Equal(psetsPath, plan.Options["ExportUserDefinedPsetsFileName"]);
            Assert.Equal("True", plan.Options["ExportUserDefinedPsets"]);
            Assert.Equal(new[] { "CoordinateBase", "ProjectSite" }, plan.UnknownConfigKeys);
        }

        [Fact]
        public void ResolvePlan_Precedence_PropertySetsBeatsConfig_OptionsBeatBoth_VersionBeatsConfig()
        {
            string cfgPsets = WriteTempFile("from_cfg.txt", "PropertySet:\tFromCfg\tI\tIfcWall\n");
            string presetPsets = WriteTempFile("from_preset.txt", "PropertySet:\tFromPreset\tI\tIfcWall\n");
            string optPsets = WriteTempFile("from_opt.txt", "PropertySet:\tFromOpt\tI\tIfcWall\n");

            string cfgJson = @"{
                ""IFCVersion"": 25,
                ""SpaceBoundaries"": 0,
                ""ExportBaseQuantities"": false,
                ""IncludeSteelElements"": true,
                ""PropertyMapping"": ""SomeTemplate"",
                ""ExportUserDefinedPsets"": true,
                ""ExportUserDefinedPsetsFileName"": ""from_cfg.txt""
            }";
            WriteTempFile("cfg.json", cfgJson);

            // 1. property_sets overrides configuration's ExportUserDefinedPsetsFileName and clears PropertyMapping;
            //    version overrides configuration's IFCVersion (IFC2x3 enables IncludeSteelElements).
            var cfg1 = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["configuration"] = "cfg.json",
                ["property_sets"] = "from_preset.txt",
                ["version"] = "IFC2x3"
            };
            var plan1 = IfcExportConfig.ResolveIfcExportPlan(cfg1, _tempDir, CultureInfo.InvariantCulture);
            Assert.Equal(presetPsets, plan1.PropertySetsPath);
            Assert.Equal(new[] { "FromPreset" }, plan1.PropertySetNames);
            Assert.False(plan1.Options.ContainsKey("PropertyMapping"));
            Assert.True(plan1.VersionFromPreset);
            Assert.Equal("IFC2x3", plan1.VersionDisplayName);
            Assert.Equal("True", plan1.Options["IncludeSteelElements"]);
            Assert.NotEqual(cfgPsets, plan1.PropertySetsPath);

            // 2. options beats both configuration and property_sets
            var cfg2 = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["configuration"] = "cfg.json",
                ["property_sets"] = "from_preset.txt",
                ["options"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["ExportUserDefinedPsetsFileName"] = "from_opt.txt",
                    ["ExportBaseQuantities"] = true,
                    ["SpaceBoundaries"] = 2,
                    ["CustomFlag"] = "yes"
                }
            };
            var plan2 = IfcExportConfig.ResolveIfcExportPlan(cfg2, _tempDir, CultureInfo.InvariantCulture);
            Assert.Equal(optPsets, plan2.PropertySetsPath);
            Assert.Equal("options", plan2.PropertySetsSource);
            Assert.Equal(new[] { "FromOpt" }, plan2.PropertySetNames);
            Assert.True(plan2.ExportBaseQuantities);
            Assert.Equal("True", plan2.Options["ExportBaseQuantities"]);
            Assert.Equal(2, plan2.SpaceBoundaryLevel);
            Assert.Equal("yes", plan2.Options["CustomFlag"]);
        }

        [Fact]
        public void ResolvePlan_MissingOrInvalidFiles_ThrowsClearBimmuxException()
        {
            // Missing configuration
            var ex1 = Assert.Throws<BimmuxException>(() =>
                IfcExportConfig.ResolveIfcExportPlan(
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["configuration"] = "missing.json" },
                    _tempDir));
            Assert.Equal("IFC_CONFIG_NOT_FOUND", ex1.ErrorCode);

            // Invalid JSON in configuration
            WriteTempFile("broken.json", "{ not json");
            var ex2 = Assert.Throws<BimmuxException>(() =>
                IfcExportConfig.ResolveIfcExportPlan(
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["configuration"] = "broken.json" },
                    _tempDir));
            Assert.Equal("IFC_CONFIG_INVALID", ex2.ErrorCode);

            // Missing property_sets
            var ex3 = Assert.Throws<BimmuxException>(() =>
                IfcExportConfig.ResolveIfcExportPlan(
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["property_sets"] = "missing.txt" },
                    _tempDir));
            Assert.Equal("IFC_PSETS_NOT_FOUND", ex3.ErrorCode);

            // Property sets file with no PropertySet: line
            WriteTempFile("empty_sets.txt", "# Only comments\n\tParamA\tText\tParamA\n");
            var ex4 = Assert.Throws<BimmuxException>(() =>
                IfcExportConfig.ResolveIfcExportPlan(
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["property_sets"] = "empty_sets.txt" },
                    _tempDir));
            Assert.Equal("IFC_PSETS_INVALID", ex4.ErrorCode);

            // Missing ExportUserDefinedPsetsFileName inside configuration (when ExportUserDefinedPsets is true)
            WriteTempFile("missing_ref.json", @"{
                ""ExportUserDefinedPsets"": true,
                ""ExportUserDefinedPsetsFileName"": ""does_not_exist.txt""
            }");
            var ex5 = Assert.Throws<BimmuxException>(() =>
                IfcExportConfig.ResolveIfcExportPlan(
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["configuration"] = "missing_ref.json" },
                    _tempDir));
            Assert.Equal("IFC_PSETS_NOT_FOUND", ex5.ErrorCode);
            Assert.Contains("formats.ifc.property_sets", ex5.Hint);

            // ExportUserDefinedPsets: false with non-existent path inside configuration is allowed
            WriteTempFile("disabled_psets.json", @"{
                ""ExportUserDefinedPsets"": false,
                ""ExportUserDefinedPsetsFileName"": ""does_not_exist.txt""
            }");
            var okPlan = IfcExportConfig.ResolveIfcExportPlan(
                new Dictionary<string, object>(StringComparer.Ordinal) { ["configuration"] = "disabled_psets.json" },
                _tempDir);
            Assert.Null(okPlan.PropertySetsPath);
            Assert.Empty(okPlan.PropertySetNames);
        }

        [Theory]
        [InlineData("Simple_PSet", "Simple_PSet")]
        [InlineData(@"\X2\041D04300431043E0440\X0\_1", "Набор_1")]
        [InlineData(@"\X2\0410\X0\\X2\0411\X0\", "АБ")]
        [InlineData(@"Set''s Name", "Set's Name")]
        [InlineData(@"\\X2\0410\X0\", @"\X2\0410\X0\")]
        [InlineData(@"Caf\X\E9", "Café")]
        public void DecodeStepString_HandlesStepEscapesAndUnicode(string raw, string expected)
        {
            Assert.Equal(expected, IfcExportConfig.DecodeStepString(raw));
        }

        [Fact]
        public void IfcFileContainsAnyPropertySet_MatchesAsciiAndEncodedNonAsciiAndIgnoresFalsePositives()
        {
            string asciiIfc = WriteTempFile("ascii.ifc",
                "ISO-10303-21;\n" +
                "DATA;\n" +
                "#10=IFCPROPERTYSINGLEVALUE('CustomSet_A',$,IFCTEXT('val'),$);\n" +
                "#11=IFCPROPERTYSETTEMPLATE('id1',#1,'CustomSet_A',$,$,$,$);\n" +
                "#12=IFCPROPERTYSET('id2',#1,'Pset_WallCommon',$,(#10));\n" +
                "#13=IFCPROPERTYSET('id3',#1,'CustomSet_B',$,(#10));\n" +
                "ENDSEC;\n");

            Assert.True(IfcExportConfig.IfcFileContainsAnyPropertySet(asciiIfc, new[] { "CustomSet_A", "CustomSet_B" }, out string matched1));
            Assert.Equal("CustomSet_B", matched1);

            // Should NOT match CustomSet_A because it only appears in IFCPROPERTYSINGLEVALUE / IFCPROPERTYSETTEMPLATE
            Assert.False(IfcExportConfig.IfcFileContainsAnyPropertySet(asciiIfc, new[] { "CustomSet_A" }, out string matchedNone));
            Assert.Null(matchedNone);

            // Encoded Cyrillic set name ("\X2\041D04300431043E0440\X0\_АР" -> "Набор_\X2\04100420\X0\")
            string cyrillicIfc = WriteTempFile("cyr.ifc",
                "ISO-10303-21;\n" +
                "DATA;\n" +
                "#20=IFCPROPERTYSET('id4',#1,\n'\\X2\\041D04300431043E0440\\X0\\_\\X2\\04100420\\X0\\',$,(#10));\n" +
                "ENDSEC;\n");

            Assert.True(IfcExportConfig.IfcFileContainsAnyPropertySet(cyrillicIfc, new[] { "Other", "Набор_АР" }, out string matched2));
            Assert.Equal("Набор_АР", matched2);
        }
    }
}
