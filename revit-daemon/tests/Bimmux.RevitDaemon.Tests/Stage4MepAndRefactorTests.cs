using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless unit tests for Stage 4 (ARC-53 &amp; ARC-54):
    /// - MepTopologyMatcher (elbows, tees, collinear skip, domain mismatch, tolerance, self-pair guard)
    /// - IR v0.2 MEP canonical hashing stability &amp; split geom/meta isolation
    /// - BimBuilder.FindFamilyTemplateCandidates priority order (no hardcoded C:\ProgramData)
    /// - BatchExporter.NormalizeExportPreset (bimplot export-preset.v0.1.json &lt;-&gt; legacy post)
    /// - SyncEngine schema v0.1/v0.2 &amp; MEP pull category expansion
    /// </summary>
    public class Stage4MepAndRefactorTests
    {
        // ------------------------------------------------------------------
        // MepTopologyMatcher tests
        // ------------------------------------------------------------------

        [Fact]
        public void MepTopologyMatcher_TwoWay90Deg_EmitsElbow()
        {
            var endpoints = new List<MepEndpoint>
            {
                new MepEndpoint("pipe/1", 1, 1000, 2000, 3000, 1, 0, 0, "piping"),
                new MepEndpoint("pipe/2", 1, 1010, 2000, 3000, 0, 1, 0, "piping")
            };

            var joints = MepTopologyMatcher.FindJoints(endpoints, toleranceMm: 50.0);

            var joint = Assert.Single(joints);
            Assert.Equal("elbow", joint.Kind);
            Assert.Equal(2, joint.Members.Count);
            Assert.Equal("pipe/1", joint.Members[0].ElementKey);
            Assert.Equal("pipe/2", joint.Members[1].ElementKey);
        }

        [Fact]
        public void MepTopologyMatcher_ThreeWayTee_IdentifiesCollinearMainPairAndBranch()
        {
            // Deliberately supply branch first to prove main-pair selection is order-independent.
            var endpoints = new List<MepEndpoint>
            {
                new MepEndpoint("duct/branch", 1, 5000, 1015, 3200, 0, -1, 0, "hvac"),
                new MepEndpoint("duct/main_a", 2, 5000, 1000, 3200, 1, 0, 0, "hvac"),
                new MepEndpoint("duct/main_b", 1, 5010, 1000, 3200, -1, 0, 0, "hvac")
            };

            var joints = MepTopologyMatcher.FindJoints(endpoints, toleranceMm: 50.0);

            var joint = Assert.Single(joints);
            Assert.Equal("tee", joint.Kind);
            Assert.Equal(3, joint.Members.Count);

            var mainKeys = new HashSet<string> { joint.Members[0].ElementKey, joint.Members[1].ElementKey };
            Assert.Contains("duct/main_a", mainKeys);
            Assert.Contains("duct/main_b", mainKeys);
            Assert.Equal("duct/branch", joint.Members[2].ElementKey);
        }

        [Theory]
        [InlineData(1, 0, 0, -1, 0, 0)]  // exact opposing straight-through
        [InlineData(1, 0, 0, 1, 0, 0)]   // exact aligned straight-through
        [InlineData(1, 0, 0, -0.995, 0.1, 0)] // ~5.7 deg (|dot| > 0.98)
        public void MepTopologyMatcher_CollinearStraightThrough_Skipped(
            double ax, double ay, double az,
            double bx, double by, double bz)
        {
            var endpoints = new List<MepEndpoint>
            {
                new MepEndpoint("pipe/a", 1, 0, 0, 2800, ax, ay, az, "piping"),
                new MepEndpoint("pipe/b", 1, 5, 0, 2800, bx, by, bz, "piping")
            };

            var joints = MepTopologyMatcher.FindJoints(endpoints, toleranceMm: 50.0);
            Assert.Empty(joints);
        }

        [Theory]
        [InlineData("piping", "hvac")]
        [InlineData("cable_tray", "conduit")]
        [InlineData("hvac", "electrical")]
        public void MepTopologyMatcher_MismatchedDomains_Skipped(string domainA, string domainB)
        {
            var endpoints = new List<MepEndpoint>
            {
                new MepEndpoint("mep/a", 1, 0, 0, 3000, 1, 0, 0, domainA),
                new MepEndpoint("mep/b", 1, 0, 0, 3000, 0, 1, 0, domainB)
            };

            var joints = MepTopologyMatcher.FindJoints(endpoints, toleranceMm: 50.0);
            Assert.Empty(joints);
        }

        [Fact]
        public void MepTopologyMatcher_OutOfToleranceEndpoints_Skipped()
        {
            var endpoints = new List<MepEndpoint>
            {
                new MepEndpoint("pipe/a", 1, 0, 0, 3000, 1, 0, 0, "piping"),
                new MepEndpoint("pipe/b", 1, 60, 0, 3000, 0, 1, 0, "piping") // 60mm > 50mm
            };

            var joints = MepTopologyMatcher.FindJoints(endpoints, toleranceMm: 50.0);
            Assert.Empty(joints);

            // Increasing tolerance to 75mm allows the joint
            var withLargerTol = MepTopologyMatcher.FindJoints(endpoints, toleranceMm: 75.0);
            Assert.Single(withLargerTol);
            Assert.Equal("elbow", withLargerTol[0].Kind);
        }

        [Fact]
        public void MepTopologyMatcher_SameElementShortSegment_NeverSelfPairs()
        {
            var endpoints = new List<MepEndpoint>
            {
                new MepEndpoint("pipe/tiny", 1, 0, 0, 3000, 1, 0, 0, "piping"),
                new MepEndpoint("pipe/tiny", 2, 20, 0, 3000, 0, 1, 0, "piping")
            };

            var joints = MepTopologyMatcher.FindJoints(endpoints, toleranceMm: 50.0);
            Assert.Empty(joints);
        }

        [Fact]
        public void MepTopologyMatcher_MultipleIndependentJoints_ResolvesAll()
        {
            var endpoints = new List<MepEndpoint>
            {
                // Joint 1: piping elbow at (0,0,2800)
                new MepEndpoint("pipe/1", 2, 0, 0, 2800, 1, 0, 0, "piping"),
                new MepEndpoint("pipe/2", 1, 5, 5, 2800, 0, 1, 0, "piping"),
                // Joint 2: cable tray tee at (5000,0,3100)
                new MepEndpoint("tray/main1", 2, 5000, 0, 3100, 1, 0, 0, "cable_tray"),
                new MepEndpoint("tray/branch", 1, 5000, 10, 3100, 0, 1, 0, "cable_tray"),
                new MepEndpoint("tray/main2", 1, 5005, 0, 3100, -1, 0, 0, "cable_tray")
            };

            var joints = MepTopologyMatcher.FindJoints(endpoints, toleranceMm: 50.0);
            Assert.Equal(2, joints.Count);
            Assert.Contains(joints, j => j.Kind == "elbow" && j.Members.Count == 2);
            Assert.Contains(joints, j => j.Kind == "tee" && j.Members.Count == 3 && j.Members[2].ElementKey == "tray/branch");
        }

        // ------------------------------------------------------------------
        // IR v0.2 MEP canonical & split hashing tests
        // ------------------------------------------------------------------

        [Theory]
        [InlineData("pipe")]
        [InlineData("duct")]
        [InlineData("cable_tray")]
        [InlineData("conduit")]
        [InlineData("mep_equipment")]
        public void ElementTracker_MepV02Kinds_CanonicalStabilityAndSplitHashIsolation(string kind)
        {
            var el = BuildSampleMepElement(kind);
            var hBase = ElementTracker.ComputeHashes(el, includeAnnotationWriteParams: true);

            Assert.True(hBase.IsV2);
            Assert.Equal(64, hBase.FullHash.Length);
            Assert.Equal(32, hBase.GeometryHash.Length);
            Assert.Equal(32, hBase.MetaHash.Length);

            // Round-trip through JsonCodec must yield identical hashes
            var roundTripped = JsonCodec.DeserializeObject(JsonCodec.Serialize(el));
            var hRt = ElementTracker.ComputeHashes(roundTripped, includeAnnotationWriteParams: true);
            Assert.Equal(hBase.Encoded, hRt.Encoded);

            // Excluded keys (revit, layer, extensions, visual-only annotation) must not alter hashes
            var withExcluded = new Dictionary<string, object>(el, StringComparer.Ordinal)
            {
                ["layer"] = "M-TEMP-LAYER",
                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["element_id"] = 123456L },
                ["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["debug"] = true },
                ["annotations"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["filter"] = "bimmux-clash",
                        ["domain"] = "clash",
                        ["status"] = "ok",
                        ["color_rgb"] = new List<object> { 0, 200, 100 }
                    }
                }
            };
            Assert.Equal(hBase.Encoded, ElementTracker.ComputeHashes(withExcluded, includeAnnotationWriteParams: true).Encoded);

            // Changing parameters only must isolate GeometryHash (so daemon runs params-only update)
            var withParamChange = new Dictionary<string, object>(el, StringComparer.Ordinal)
            {
                ["parameters"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["Mark"] = "MEP-999",
                    ["Comments"] = "Updated param only"
                }
            };
            var hParam = ElementTracker.ComputeHashes(withParamChange, includeAnnotationWriteParams: true);
            Assert.Equal(hBase.GeometryHash, hParam.GeometryHash);
            Assert.NotEqual(hBase.MetaHash, hParam.MetaHash);
            Assert.NotEqual(hBase.FullHash, hParam.FullHash);

            // Changing annotation write_parameters only must preserve FullHash & GeometryHash while changing MetaHash
            var withWriteParam = new Dictionary<string, object>(el, StringComparer.Ordinal)
            {
                ["annotations"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["filter"] = "bimmux-agr",
                        ["domain"] = "agr",
                        ["status"] = "ok",
                        ["write_parameters"] = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["Comments"] = "AGR Verified"
                        }
                    }
                }
            };
            var hWp = ElementTracker.ComputeHashes(withWriteParam, includeAnnotationWriteParams: true);
            Assert.Equal(hBase.FullHash, hWp.FullHash);
            Assert.Equal(hBase.GeometryHash, hWp.GeometryHash);
            Assert.NotEqual(hBase.MetaHash, hWp.MetaHash);

            // Changing MEP sizing/geometry must alter GeometryHash & FullHash while preserving MetaHash
            var withGeomChange = new Dictionary<string, object>(el, StringComparer.Ordinal);
            if (kind == "pipe" || kind == "conduit")
                withGeomChange["diameter_mm"] = 200.0;
            else if (kind == "duct" || kind == "cable_tray")
                withGeomChange["width_mm"] = 600.0;
            else
                withGeomChange["rotation_deg"] = 90.0;

            var hGeom = ElementTracker.ComputeHashes(withGeomChange, includeAnnotationWriteParams: true);
            Assert.NotEqual(hBase.GeometryHash, hGeom.GeometryHash);
            Assert.Equal(hBase.MetaHash, hGeom.MetaHash);
            Assert.NotEqual(hBase.FullHash, hGeom.FullHash);
        }

        private static Dictionary<string, object> BuildSampleMepElement(string kind)
        {
            var baseDict = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = $"mep/L1/{kind}/main_01",
                ["kind"] = kind,
                ["level"] = "L01",
                ["parameters"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["Mark"] = "MEP-01"
                }
            };

            if (kind == "mep_equipment")
            {
                baseDict["location"] = new List<object> { 2000.0, 3000.0, 0.0 };
                baseDict["rotation_deg"] = 0.0;
                baseDict["category"] = "OST_MechanicalEquipment";
                baseDict["family_name"] = "AHU_Standard";
                baseDict["type_name"] = "AHU-1000";
                return baseDict;
            }

            baseDict["curve"] = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "line",
                ["start"] = new List<object> { 0.0, 0.0, 2800.0 },
                ["end"] = new List<object> { 6000.0, 0.0, 2800.0 }
            };

            switch (kind)
            {
                case "pipe":
                    baseDict["system_type"] = "Domestic Cold Water";
                    baseDict["type_name"] = "Standard";
                    baseDict["diameter_mm"] = 100.0;
                    baseDict["slope"] = 0.02;
                    break;
                case "duct":
                    baseDict["system_type"] = "Supply Air";
                    baseDict["type_name"] = "Default";
                    baseDict["shape"] = "rectangular";
                    baseDict["width_mm"] = 400.0;
                    baseDict["height_mm"] = 250.0;
                    break;
                case "cable_tray":
                    baseDict["service_type"] = "Power";
                    baseDict["type_name"] = "Ladder Cable Tray";
                    baseDict["width_mm"] = 300.0;
                    baseDict["height_mm"] = 100.0;
                    break;
                case "conduit":
                    baseDict["type_name"] = "EMT";
                    baseDict["diameter_mm"] = 32.0;
                    break;
            }

            return baseDict;
        }

        // ------------------------------------------------------------------
        // BimBuilder.FindFamilyTemplateCandidates priority & non-hardcoded paths
        // ------------------------------------------------------------------

        [Fact]
        public void BimBuilder_FindFamilyTemplateCandidates_RespectsEnvAppAndCommonAppDataPriority()
        {
            string envDir = Path.Combine("X:", "EnvTemplates");
            string appDir = Path.Combine("Y:", "RevitAppTemplates");
            string commonData = Path.Combine("Z:", "CustomProgramData");

            var candidates = BimBuilder.FindFamilyTemplateCandidates("2025", appDir, envDir, commonData);

            Assert.NotEmpty(candidates);

            int firstEnvIdx = candidates.FindIndex(p => p.StartsWith(envDir, StringComparison.OrdinalIgnoreCase));
            int lastEnvIdx = candidates.FindLastIndex(p => p.StartsWith(envDir, StringComparison.OrdinalIgnoreCase));
            int firstAppIdx = candidates.FindIndex(p => p.StartsWith(appDir, StringComparison.OrdinalIgnoreCase));
            int lastAppIdx = candidates.FindLastIndex(p => p.StartsWith(appDir, StringComparison.OrdinalIgnoreCase));
            int firstCommonIdx = candidates.FindIndex(p => p.StartsWith(commonData, StringComparison.OrdinalIgnoreCase));

            Assert.Equal(0, firstEnvIdx);
            Assert.True(lastEnvIdx < firstAppIdx, "All env override candidates must precede appTemplatePath candidates.");
            Assert.True(lastAppIdx < firstCommonIdx, "All appTemplatePath candidates must precede CommonApplicationData fallback candidates.");

            // Must include versioned RVT 2025 folder under commonData and never hardcode C:\ProgramData
            string expectedCommonPrefix = Path.Combine(commonData, "Autodesk", "RVT 2025", "Family Templates");
            Assert.Contains(candidates, p => p.StartsWith(expectedCommonPrefix, StringComparison.OrdinalIgnoreCase));
            Assert.DoesNotContain(candidates, p => p.StartsWith(@"C:\ProgramData", StringComparison.OrdinalIgnoreCase));
        }

        [Fact]
        public void BimBuilder_FindFamilyTemplateCandidates_DirectRftEnvOverrideComesFirstAndDeduplicates()
        {
            string directRft = Path.Combine("D:", "Standards", "CustomGeneric.rft");
            string sharedDir = Path.Combine("D:", "RevitTemplates");

            var candidates = BimBuilder.FindFamilyTemplateCandidates("2026", sharedDir, directRft, string.Empty);

            Assert.Equal(directRft, candidates[0]);
            Assert.Contains(candidates, p => p == Path.Combine(sharedDir, "Metric Generic Model.rft"));
            Assert.Contains(candidates, p => p == Path.Combine(sharedDir, "Russian", "Метрическая система, типовая модель.rft"));

            // Duplicate roots must not emit duplicate candidates
            var deduped = BimBuilder.FindFamilyTemplateCandidates("2026", sharedDir, sharedDir, string.Empty);
            Assert.Equal(deduped.Count, deduped.Distinct(StringComparer.OrdinalIgnoreCase).Count());
        }

        // ------------------------------------------------------------------
        // BatchExporter.NormalizeExportPreset (bimplot export-preset.v0.1.json)
        // ------------------------------------------------------------------

        [Fact]
        public void BatchExporter_NormalizeExportPreset_HandlesBimplotV01Contract()
        {
            const string bimplotPresetJson = @"{
                ""preset_version"": ""0.1"",
                ""producer"": ""bimplot"",
                ""name"": ""Stage P Architectural Release"",
                ""out_dir"": ""./OUT/StageP"",
                ""dry_run"": true,
                ""select"": {
                    ""kind"": ""3d"",
                    ""where"": [""View Name~*Export*""]
                },
                ""naming"": {
                    ""pattern"": ""{View Name}"",
                    ""folder_by"": ""{Format}"",
                    ""translit"": true
                },
                ""formats"": {
                    ""pdf"": { ""combine"": true },
                    ""dwf"": { ""dwfx"": true }
                },
                ""package"": {
                    ""zip"": true,
                    ""manifest"": false
                }
            }";

            var raw = JsonCodec.DeserializeObject(bimplotPresetJson);
            var norm = BatchExporter.NormalizeExportPreset(raw);

            Assert.Equal("0.1", JsonCodec.GetString(norm, "preset_version"));
            Assert.Equal("bimplot", JsonCodec.GetString(norm, "producer"));
            Assert.Equal("Stage P Architectural Release", JsonCodec.GetString(norm, "name"));
            Assert.True(JsonCodec.GetBool(norm, "dry_run", false));

            var sel = JsonCodec.GetObject(norm, "select");
            Assert.Equal("3d", JsonCodec.GetString(sel, "kind"));

            // Formats explicitly present without an "enabled" flag default to enabled=true
            var formats = JsonCodec.GetObject(norm, "formats");
            Assert.True(JsonCodec.GetBool(JsonCodec.GetObject(formats, "pdf"), "enabled", false));
            Assert.True(JsonCodec.GetBool(JsonCodec.GetObject(formats, "dwf"), "enabled", false));
            Assert.True(JsonCodec.GetBool(JsonCodec.GetObject(formats, "dwf"), "dwfx", false));

            // package: { zip, manifest } is honored and mirrored to post for backwards compatibility
            var pkg = JsonCodec.GetObject(norm, "package");
            var post = JsonCodec.GetObject(norm, "post");
            Assert.True(JsonCodec.GetBool(pkg, "zip", false));
            Assert.False(JsonCodec.GetBool(pkg, "manifest", true));
            Assert.True(JsonCodec.GetBool(post, "zip", false));
            Assert.False(JsonCodec.GetBool(post, "manifest", true));
        }

        [Fact]
        public void BatchExporter_NormalizeExportPreset_LegacyPostAndExplicitDisabledFormatsPreserved()
        {
            var legacy = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["out_dir"] = "./OUT",
                ["formats"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["pdf"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["enabled"] = true },
                    ["dwg"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["enabled"] = false }
                },
                ["post"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["zip"] = true,
                    ["manifest"] = true,
                    ["manifest_name"] = "custom_manifest.json"
                }
            };

            var norm = BatchExporter.NormalizeExportPreset(legacy);

            Assert.Equal("0.1", JsonCodec.GetString(norm, "preset_version"));
            Assert.Equal("bimmux", JsonCodec.GetString(norm, "producer"));

            var formats = JsonCodec.GetObject(norm, "formats");
            Assert.True(JsonCodec.GetBool(JsonCodec.GetObject(formats, "pdf"), "enabled", false));
            Assert.False(JsonCodec.GetBool(JsonCodec.GetObject(formats, "dwg"), "enabled", true));

            var pkg = JsonCodec.GetObject(norm, "package");
            Assert.True(JsonCodec.GetBool(pkg, "zip", false));
            Assert.True(JsonCodec.GetBool(pkg, "manifest", false));
            Assert.Equal("custom_manifest.json", JsonCodec.GetString(pkg, "manifest_name"));
        }

        // ------------------------------------------------------------------
        // SyncEngine v0.2 schema version & MEP category shortcut tests
        // ------------------------------------------------------------------

        [Theory]
        [InlineData("0.1", true)]
        [InlineData("0.2", true)]
        [InlineData(" 0.2 ", true)]
        [InlineData("0.3", true)]
        [InlineData("0.4", true)]
        [InlineData("0.5", false)]
        [InlineData("", false)]
        [InlineData(null, false)]
        public void SyncEngine_IsSupportedSchemaVersion_AcceptsV01ThroughV04(string version, bool expected)
        {
            Assert.Equal(expected, SyncEngine.IsSupportedSchemaVersion(version));
        }

        [Fact]
        public void SyncEngine_ExpandPullCategories_ExpandsMepShortcutCaseInsensitively()
        {
            var expanded = SyncEngine.ExpandPullCategories(new[] { "mep" });

            Assert.Contains("Pipes", expanded);
            Assert.Contains("Ducts", expanded);
            Assert.Contains("CableTrays", expanded);
            Assert.Contains("Conduits", expanded);
            Assert.Contains("MepEquipment", expanded);
            Assert.DoesNotContain("Walls", expanded);
        }
    }
}
