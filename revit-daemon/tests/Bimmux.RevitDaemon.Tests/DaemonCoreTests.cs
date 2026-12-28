using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless unit tests for pure-managed Revit daemon core logic.
    /// Deliberately exercises ONLY pure-managed methods (JsonCodec, GuardPolicy.MatchesPattern,
    /// BimmuxException.Classify/ToErrorDict, ElementTracker hashing/parsing/annotation helpers)
    /// so RevitAPI.dll is never loaded at runtime in CI.
    /// </summary>
    public class DaemonCoreTests
    {
        private const string GoldenExpectedFullHash = "334d9c823dd1c09915414176bc1a852be3a7e4447b5562d9df83a5f674f47175";
        private const string GoldenExpectedGeomHash = "81895b3d457a288557f397eee696aa43";
        private const string GoldenExpectedMetaHash = "c5fd4693c37d223fd7075cb9287eb4a4";

        private static Dictionary<string, object> BuildGoldenElementDict()
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "wall/golden_01",
                ["kind"] = "wall",
                ["name"] = "Стена наружная 200мм",
                ["height"] = 3600.0,
                ["base_offset"] = -0.0,
                ["top_offset"] = -0.00001,
                ["curve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "line",
                    ["start"] = new List<object> { 0.0, 1.00005, 0.0 },
                    ["end"] = new List<object> { 6000.0, -1.00005, 0.0 }
                },
                ["parameters"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["Mark"] = "W-01",
                    ["МССК"] = "01.02.03"
                },
                ["layer"] = "A-WALL-IGNORED",
                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["element_id"] = 99999L
                },
                ["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["custom"] = true
                },
                ["annotations"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["filter"] = "bimmux-struct",
                        ["domain"] = "structural",
                        ["status"] = "warn",
                        ["color_rgb"] = new List<object> { 255L, 165L, 0L },
                        ["write_parameters"] = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["Comments"] = "Проверка прогиба: 1.0001"
                        }
                    }
                }
            };
        }

        // ------------------------------------------------------------------
        // JsonCodec tests
        // ------------------------------------------------------------------

        [Fact]
        public void JsonCodec_RoundTrip_NestedObjectsArraysPrimitivesAndCyrillic()
        {
            var payload = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["name"] = "Стена наружная 200мм",
                ["count"] = 42,
                ["ratio"] = 3.1415,
                ["enabled"] = true,
                ["empty"] = null,
                ["nested"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["code"] = "01.02.03"
                },
                ["items"] = new List<object> { 1, "two", false }
            };

            string json = JsonCodec.Serialize(payload);
            Assert.Contains("Стена наружная 200мм", json);

            var decoded = JsonCodec.DeserializeObject(json);
            Assert.Equal("Стена наружная 200мм", Assert.IsType<string>(decoded["name"]));
            Assert.Equal(42L, Assert.IsType<long>(decoded["count"]));
            Assert.Equal(3.1415, Assert.IsType<double>(decoded["ratio"]), 6);
            Assert.True(Assert.IsType<bool>(decoded["enabled"]));
            Assert.Null(decoded["empty"]);

            var nested = Assert.IsType<Dictionary<string, object>>(decoded["nested"]);
            Assert.Equal("01.02.03", Assert.IsType<string>(nested["code"]));

            var items = Assert.IsType<List<object>>(decoded["items"]);
            Assert.Equal(3, items.Count);
            Assert.Equal(1L, Assert.IsType<long>(items[0]));
            Assert.Equal("two", Assert.IsType<string>(items[1]));
            Assert.False(Assert.IsType<bool>(items[2]));
        }

        [Theory]
        [InlineData(null)]
        [InlineData("")]
        [InlineData("   \t\r\n  ")]
        public void JsonCodec_DeserializeObject_EmptyOrWhitespace_ReturnsEmptyDict(string raw)
        {
            var dict = JsonCodec.DeserializeObject(raw);
            Assert.NotNull(dict);
            Assert.Empty(dict);
        }

        [Theory]
        [InlineData("[1, 2, 3]")]
        [InlineData("\"just a string\"")]
        [InlineData("12345")]
        public void JsonCodec_DeserializeObject_NonObjectRoot_ThrowsFormatException(string raw)
        {
            Assert.Throws<FormatException>(() => JsonCodec.DeserializeObject(raw));
        }

        [Fact]
        public void JsonCodec_TypedAccessors_ReturnValuesAndFallbacks()
        {
            var dict = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["str"] = "hello",
                ["num_str"] = 123,
                ["int_ok"] = 77L,
                ["int_bad"] = "not-an-int",
                ["bool_ok"] = true,
                ["bool_str"] = "false",
                ["bool_bad"] = "not-a-bool",
                ["obj_ok"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["k"] = "v" },
                ["obj_bad"] = "scalar",
                ["null_val"] = null
            };

            Assert.Equal("hello", JsonCodec.GetString(dict, "str", "fb"));
            Assert.Equal("123", JsonCodec.GetString(dict, "num_str", "fb"));
            Assert.Equal("fb", JsonCodec.GetString(dict, "missing", "fb"));
            Assert.Equal("fb", JsonCodec.GetString(dict, "null_val", "fb"));
            Assert.Equal("fb", JsonCodec.GetString(null, "str", "fb"));

            Assert.Equal(77, JsonCodec.GetInt(dict, "int_ok", -1));
            Assert.Equal(-1, JsonCodec.GetInt(dict, "int_bad", -1));
            Assert.Equal(-1, JsonCodec.GetInt(dict, "missing", -1));
            Assert.Equal(-1, JsonCodec.GetInt(null, "int_ok", -1));

            Assert.True(JsonCodec.GetBool(dict, "bool_ok", false));
            Assert.False(JsonCodec.GetBool(dict, "bool_str", true));
            Assert.True(JsonCodec.GetBool(dict, "bool_bad", true));
            Assert.False(JsonCodec.GetBool(dict, "missing", false));
            Assert.True(JsonCodec.GetBool(null, "bool_ok", true));

            var sub = JsonCodec.GetObject(dict, "obj_ok");
            Assert.Equal("v", sub["k"]);
            Assert.Empty(JsonCodec.GetObject(dict, "obj_bad"));
            Assert.Empty(JsonCodec.GetObject(dict, "missing"));
            Assert.Empty(JsonCodec.GetObject(null, "obj_ok"));
        }

        // ------------------------------------------------------------------
        // GuardPolicy.MatchesPattern & GuardViolationException tests
        // ------------------------------------------------------------------

        [Theory]
        [InlineData("Tower_AR_2026", "Tower_AR_2026", true)]
        [InlineData("Project_AR_Main.rvt", "ar_main", true)]
        [InlineData("Project_AR_Main.rvt", "  AR_MAIN  ", true)]
        [InlineData("Tower_AR_Main.rvt", "tower_*_main*", true)]
        [InlineData("Tower_AR_Main.rvt", "*.rvt", true)]
        [InlineData("Tower_AR_Main.rvt", "kr_*", false)]
        [InlineData("Level_01", "level_??", true)]
        [InlineData("Level_1", "level_??", false)]
        [InlineData("model (v1.2).rvt", "*v1.2*", true)]
        [InlineData("model (v1X2).rvt", "*v1.2*", false)]
        [InlineData("", "abc", false)]
        [InlineData("   ", "abc", false)]
        [InlineData(null, "abc", false)]
        [InlineData("abc", "", false)]
        [InlineData("abc", "   ", false)]
        [InlineData("abc", null, false)]
        public void GuardPolicy_MatchesPattern_HandlesWildcardsSubstringsCaseAndEmpty(
            string value,
            string pattern,
            bool expected)
        {
            Assert.Equal(expected, GuardPolicy.MatchesPattern(value, pattern));
        }

        [Fact]
        public void GuardViolationException_ProducesNonRetryableStructuredErrorDict()
        {
            var ctx = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["active_document"] = "Prod_Model_AR",
                ["matched_rule"] = "*Prod*"
            };
            var ex = new GuardViolationException(
                "READ_ONLY_GUARD",
                "Document is protected.",
                hint: "Unlock via bimmux guard unlock.",
                context: ctx);

            Assert.Equal("READ_ONLY_GUARD", ex.ErrorCode);
            Assert.False(ex.Retryable);

            var dict = ex.ToErrorDict();
            Assert.Equal("READ_ONLY_GUARD", Assert.IsType<string>(dict["code"]));
            Assert.Equal("Document is protected.", Assert.IsType<string>(dict["message"]));
            Assert.False(Assert.IsType<bool>(dict["retryable"]));
            Assert.Equal("Unlock via bimmux guard unlock.", Assert.IsType<string>(dict["hint"]));
            Assert.Same(ctx, dict["context"]);
        }

        [Fact]
        public void GuardPolicy_MissingGuardsFile_LoadsAsEmptyAndAllowsWrites()
        {
            var root = Path.Combine(Path.GetTempPath(), $"bimmux_guard_missing_{Guid.NewGuid():N}");
            var path = Path.Combine(root, "nested", "guards.json");
            try
            {
                var cfg = GuardPolicy.LoadConfigFrom(path);
                Assert.Empty(Assert.IsType<List<object>>(cfg["read_only_docs"]));
                Assert.Empty(Assert.IsType<List<object>>(cfg["read_only_pids"]));
                Assert.Empty(Assert.IsType<List<object>>(cfg["read_only_versions"]));

                GuardPolicy.AssertWritableAt(path, "SAMPLE_01", @"C:\models\SAMPLE_01.rvt", false, 4242, "2026");
                Assert.False(GuardPolicy.IsProtectedAt(path, "SAMPLE_01", @"C:\models\SAMPLE_01.rvt", false, 4242, "2026", out var reason));
                Assert.Null(reason);
            }
            finally
            {
                if (Directory.Exists(root)) Directory.Delete(root, true);
            }
        }

        [Theory]
        [InlineData("")]
        [InlineData("   \r\n\t  ")]
        [InlineData("{ invalid json")]
        [InlineData("not json")]
        [InlineData("[1, 2]")]
        [InlineData("null")]
        [InlineData("{\"read_only_docs\": \"SAMPLE\"}")]
        [InlineData("{\"read_only_pids\": null}")]
        [InlineData("{\"read_only_versions\": {}}")]
        [InlineData("{\"read_only_docs\": [\"SAMPLE_*\", 123]}")]
        public void GuardPolicy_CorruptEmptyOrWronglyTypedGuardsFile_FailsClosed(string body)
        {
            var root = Path.Combine(Path.GetTempPath(), $"bimmux_guard_corrupt_{Guid.NewGuid():N}");
            Directory.CreateDirectory(root);
            var path = Path.Combine(root, "guards.json");
            try
            {
                File.WriteAllText(path, body, new System.Text.UTF8Encoding(false));

                var loadEx = Assert.Throws<GuardViolationException>(() => GuardPolicy.LoadConfigFrom(path));
                Assert.Equal("GUARDS_FILE_CORRUPT", loadEx.ErrorCode);
                Assert.Contains("guards.json", loadEx.Message, StringComparison.OrdinalIgnoreCase);
                Assert.Contains("guards.json", loadEx.Hint, StringComparison.OrdinalIgnoreCase);

                var writeEx = Assert.Throws<GuardViolationException>(() =>
                    GuardPolicy.AssertWritableAt(path, "SAMPLE_01", "", false, 4242, "2026"));
                Assert.Equal("GUARDS_FILE_CORRUPT", writeEx.ErrorCode);
                Assert.Contains("guards.json", writeEx.Message, StringComparison.OrdinalIgnoreCase);

                Assert.True(GuardPolicy.IsProtectedAt(path, "SAMPLE_01", "", false, 4242, "2026", out var reason));
                Assert.Contains("guards.json", reason, StringComparison.OrdinalIgnoreCase);
            }
            finally
            {
                if (Directory.Exists(root)) Directory.Delete(root, true);
            }
        }

        [Fact]
        public void GuardPolicy_UnreadableDirectoryAtGuardsPath_FailsClosed()
        {
            var root = Path.Combine(Path.GetTempPath(), $"bimmux_guard_dir_{Guid.NewGuid():N}");
            var path = Path.Combine(root, "guards.json");
            Directory.CreateDirectory(path);
            try
            {
                var ex = Assert.Throws<GuardViolationException>(() => GuardPolicy.LoadConfigFrom(path));
                Assert.Equal("GUARDS_FILE_UNREADABLE", ex.ErrorCode);
                Assert.Contains("guards.json", ex.Message, StringComparison.OrdinalIgnoreCase);

                Assert.True(GuardPolicy.IsProtectedAt(path, "SAMPLE_01", "", false, 4242, "2026", out var reason));
                Assert.Contains("guards.json", reason, StringComparison.OrdinalIgnoreCase);
            }
            finally
            {
                if (Directory.Exists(root)) Directory.Delete(root, true);
            }
        }

        [Fact]
        public void GuardPolicy_SaveConfigTo_WritesAtomicallyAndEnforcesRulesWithoutTmpLeftovers()
        {
            var root = Path.Combine(Path.GetTempPath(), $"bimmux_guard_save_{Guid.NewGuid():N}");
            var path = Path.Combine(root, "guards.json");
            try
            {
                var cfg = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["read_only_docs"] = new List<object> { "SAMPLE_*", "sample_*" },
                    ["read_only_pids"] = new List<object> { "9001" },
                    ["read_only_versions"] = new List<object> { "2024" }
                };

                GuardPolicy.SaveConfigTo(path, cfg);
                // Replace existing file atomically a second time as well.
                GuardPolicy.SaveConfigTo(path, cfg);

                var loaded = GuardPolicy.LoadConfigFrom(path);
                var docs = Assert.IsType<List<object>>(loaded["read_only_docs"]);
                Assert.Single(docs);
                Assert.Equal("SAMPLE_*", docs[0]);

                Assert.Empty(Directory.GetFiles(root, "*.tmp"));

                Assert.Throws<GuardViolationException>(() =>
                    GuardPolicy.AssertWritableAt(path, "SAMPLE_01", "", false, 1000, "2026"));
                Assert.Throws<GuardViolationException>(() =>
                    GuardPolicy.AssertWritableAt(path, "SANDBOX", "", false, 9001, "2026"));
                Assert.Throws<GuardViolationException>(() =>
                    GuardPolicy.AssertWritableAt(path, "SANDBOX", "", false, 1000, "2024"));
                GuardPolicy.AssertWritableAt(path, "SANDBOX", "", false, 1000, "2026");

                // UTF-8 BOM + partial JSON object still loads cleanly.
                File.WriteAllText(path, "{\"read_only_docs\":[\"LOCKED_*\"]}", new System.Text.UTF8Encoding(true));
                Assert.True(GuardPolicy.IsProtectedAt(path, "LOCKED_A", "", false, 1000, "2026", out _));
                Assert.False(GuardPolicy.IsProtectedAt(path, "SANDBOX", "", false, 1000, "2026", out _));
            }
            finally
            {
                if (Directory.Exists(root)) Directory.Delete(root, true);
            }
        }

        // ------------------------------------------------------------------
        // BimmuxException.Classify & ToErrorDict tests
        // ------------------------------------------------------------------

        [Fact]
        public void BimmuxException_Classify_PathTooLongException_MapsToMaxPathExceeded()
        {
            var raw = new PathTooLongException("Path exceeds OS limit.");
            var classified = BimmuxException.Classify(raw, syncKey: "export/sheet_01");

            Assert.Equal("MAX_PATH_EXCEEDED", classified.ErrorCode);
            Assert.False(classified.Retryable);
            Assert.Equal("export/sheet_01", classified.SyncKey);
            Assert.False(string.IsNullOrWhiteSpace(classified.Hint));
            Assert.Same(raw, classified.InnerException);
        }

        [Fact]
        public void BimmuxException_Classify_NotSupportedException_MapsToUnsupportedOperation()
        {
            var classified = BimmuxException.Classify(new NotSupportedException("Unsupported kind 'mesh_v2'."), "el/1");

            Assert.Equal("UNSUPPORTED_OPERATION", classified.ErrorCode);
            Assert.False(classified.Retryable);
            Assert.Equal("el/1", classified.SyncKey);
            Assert.Contains("scene-ir.v0.1.json", classified.Hint);
        }

        [Fact]
        public void BimmuxException_Classify_ArgumentException_MapsToInvalidParams()
        {
            var classified = BimmuxException.Classify(new ArgumentException("Missing required 'level' field."), "wall/01");

            Assert.Equal("INVALID_PARAMS", classified.ErrorCode);
            Assert.False(classified.Retryable);
            Assert.Equal("wall/01", classified.SyncKey);
        }

        [Theory]
        [InlineData("No active Revit document is open.", "NO_ACTIVE_DOCUMENT", null)]
        [InlineData("Line length is too short for Revit ShortCurveTolerance.", "SHORT_CURVE", "curve")]
        [InlineData("Cannot create short curve segment.", "SHORT_CURVE", "curve")]
        [InlineData("CurveLoop must be contiguous.", "UNCLOSED_LOOP", "boundary")]
        [InlineData("Slab boundary loop is not closed.", "UNCLOSED_LOOP", "boundary")]
        [InlineData("Document is read-only and cannot be modified.", "DOCUMENT_READ_ONLY", null)]
        [InlineData("Target file path exceeds 260 characters.", "MAX_PATH_EXCEEDED", null)]
        [InlineData("Длина пути превышает 260 знаков.", "MAX_PATH_EXCEEDED", null)]
        [InlineData("Unexpected internal Revit failure.", "REVIT_API_ERROR", null)]
        public void BimmuxException_Classify_InvalidOperationMessages_MapsExpectedCodes(
            string message,
            string expectedCode,
            string expectedField)
        {
            var classified = BimmuxException.Classify(new InvalidOperationException(message), syncKey: "wall/test");

            Assert.Equal(expectedCode, classified.ErrorCode);
            Assert.Equal(expectedField, classified.Field);
            Assert.Equal("wall/test", classified.SyncKey);
            Assert.False(classified.Retryable);
            Assert.False(string.IsNullOrWhiteSpace(classified.Hint));
        }

        [Fact]
        public void BimmuxException_Classify_PreservesExistingBimmuxExceptionAndAttachesSyncKey()
        {
            var ctx = new Dictionary<string, object>(StringComparer.Ordinal) { ["available_levels"] = new List<object> { "L01" } };
            var original = new BimmuxException(
                "LEVEL_NOT_FOUND",
                "Level 'L99' not found.",
                hint: "Use L01.",
                retryable: false,
                syncKey: null,
                field: "level",
                context: ctx);

            var wrapped = BimmuxException.Classify(original, syncKey: "wall/north");
            Assert.NotSame(original, wrapped);
            Assert.Equal("LEVEL_NOT_FOUND", wrapped.ErrorCode);
            Assert.Equal("wall/north", wrapped.SyncKey);
            Assert.Equal("level", wrapped.Field);
            Assert.Equal("Use L01.", wrapped.Hint);
            Assert.Same(ctx, wrapped.Context);

            // When SyncKey is already populated, Classify returns the original instance unchanged.
            var same = BimmuxException.Classify(wrapped, syncKey: "wall/other");
            Assert.Same(wrapped, same);
            Assert.Equal("wall/north", same.SyncKey);
        }

        [Fact]
        public void BimmuxException_ToErrorDict_IncludesOptionalFieldsOnlyWhenPresent()
        {
            var minimal = new BimmuxException("  ", "Generic failure");
            var minDict = minimal.ToErrorDict();

            Assert.Equal("REVIT_API_ERROR", Assert.IsType<string>(minDict["code"]));
            Assert.Equal("Generic failure", Assert.IsType<string>(minDict["message"]));
            Assert.False(Assert.IsType<bool>(minDict["retryable"]));
            Assert.False(minDict.ContainsKey("hint"));
            Assert.False(minDict.ContainsKey("sync_key"));
            Assert.False(minDict.ContainsKey("field"));
            Assert.False(minDict.ContainsKey("context"));

            var full = new BimmuxException(
                "SHORT_CURVE",
                "Segment too short",
                hint: "Merge tiny segments",
                retryable: true,
                syncKey: "wall/tiny",
                field: "curve",
                context: new Dictionary<string, object>(StringComparer.Ordinal) { ["length_mm"] = 0.4 });
            var fullDict = full.ToErrorDict();

            Assert.Equal("SHORT_CURVE", Assert.IsType<string>(fullDict["code"]));
            Assert.Equal("Segment too short", Assert.IsType<string>(fullDict["message"]));
            Assert.True(Assert.IsType<bool>(fullDict["retryable"]));
            Assert.Equal("Merge tiny segments", Assert.IsType<string>(fullDict["hint"]));
            Assert.Equal("wall/tiny", Assert.IsType<string>(fullDict["sync_key"]));
            Assert.Equal("curve", Assert.IsType<string>(fullDict["field"]));
            Assert.True(fullDict.ContainsKey("context"));
        }

        // ------------------------------------------------------------------
        // ElementTracker canonical & split hashing tests (Rust == Python == C#)
        // ------------------------------------------------------------------

        [Fact]
        public void ElementTracker_ComputeHashes_MatchesCrossLanguageGoldenVector_FromDict()
        {
            var golden = BuildGoldenElementDict();
            var hashes = ElementTracker.ComputeHashes(golden);

            Assert.True(hashes.IsV2);
            Assert.Equal(GoldenExpectedFullHash, hashes.FullHash);
            Assert.Equal(GoldenExpectedGeomHash, hashes.GeometryHash);
            Assert.Equal(GoldenExpectedMetaHash, hashes.MetaHash);
            Assert.Equal(
                $"v2:{GoldenExpectedFullHash}:{GoldenExpectedGeomHash}:{GoldenExpectedMetaHash}",
                hashes.Encoded);
        }

        [Fact]
        public void ElementTracker_ComputeHashes_MatchesCrossLanguageGoldenVector_FromJsonCodec()
        {
            const string goldenJson = @"{
                ""sync_key"": ""wall/golden_01"",
                ""kind"": ""wall"",
                ""name"": ""Стена наружная 200мм"",
                ""height"": 3600.0,
                ""base_offset"": -0.0,
                ""top_offset"": -0.00001,
                ""curve"": {
                    ""type"": ""line"",
                    ""start"": [0.0, 1.00005, 0.0],
                    ""end"": [6000.0, -1.00005, 0.0]
                },
                ""parameters"": {
                    ""Mark"": ""W-01"",
                    ""МССК"": ""01.02.03""
                },
                ""layer"": ""A-WALL-IGNORED"",
                ""revit"": { ""element_id"": 99999 },
                ""extensions"": { ""custom"": true },
                ""annotations"": [
                    {
                        ""filter"": ""bimmux-struct"",
                        ""domain"": ""structural"",
                        ""status"": ""warn"",
                        ""color_rgb"": [255, 165, 0],
                        ""write_parameters"": { ""Comments"": ""Проверка прогиба: 1.0001"" }
                    }
                ]
            }";

            var decoded = JsonCodec.DeserializeObject(goldenJson);
            var hashes = ElementTracker.ComputeHashes(decoded);

            Assert.Equal(GoldenExpectedFullHash, hashes.FullHash);
            Assert.Equal(GoldenExpectedGeomHash, hashes.GeometryHash);
            Assert.Equal(GoldenExpectedMetaHash, hashes.MetaHash);
        }

        [Fact]
        public void ElementTracker_ComputeHashes_EquivalentNormalizedInput_MatchesFullAndGeom()
        {
            var equiv = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "wall",
                ["sync_key"] = "wall/golden_01",
                ["name"] = "Стена наружная 200мм",
                ["height"] = 3600L,
                ["base_offset"] = 0L,
                ["top_offset"] = 0L,
                ["curve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["end"] = new List<object> { 6000L, -1.0001, 0L },
                    ["start"] = new List<object> { 0L, 1.0001, 0L },
                    ["type"] = "line"
                },
                ["parameters"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["МССК"] = "01.02.03",
                    ["Mark"] = "W-01"
                }
            };

            var equivHashes = ElementTracker.ComputeHashes(equiv);
            Assert.Equal(GoldenExpectedFullHash, equivHashes.FullHash);
            Assert.Equal(GoldenExpectedGeomHash, equivHashes.GeometryHash);
            Assert.NotEqual(GoldenExpectedMetaHash, equivHashes.MetaHash);
        }

        [Fact]
        public void ElementTracker_ComputeHashes_IsolatesGeometryFromParametersAndWriteParameters()
        {
            var baseEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "wall/iso_01",
                ["kind"] = "wall",
                ["height"] = 3000.0,
                ["curve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "line",
                    ["start"] = new List<object> { 0, 0, 0 },
                    ["end"] = new List<object> { 5000, 0, 0 }
                },
                ["parameters"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["Mark"] = "W-01"
                }
            };
            var hBase = ElementTracker.ComputeHashes(baseEl);

            // Visual-only annotation (no write_parameters) leaves all three hashes untouched.
            var withVisualAnn = new Dictionary<string, object>(baseEl, StringComparer.Ordinal)
            {
                ["annotations"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["filter"] = "bimmux-insolation",
                        ["domain"] = "insolation",
                        ["status"] = "ok",
                        ["color_rgb"] = new List<object> { 76, 183, 130 }
                    }
                }
            };
            var hVisual = ElementTracker.ComputeHashes(withVisualAnn);
            Assert.Equal(hBase.Encoded, hVisual.Encoded);

            // Adding annotations[].write_parameters alters MetaHash only (FullHash & GeometryHash stay stable).
            var withWriteParams = new Dictionary<string, object>(baseEl, StringComparer.Ordinal)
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
                            ["Comments"] = "АГР ОК"
                        }
                    }
                }
            };
            var hWp = ElementTracker.ComputeHashes(withWriteParams, includeAnnotationWriteParams: true);
            Assert.Equal(hBase.FullHash, hWp.FullHash);
            Assert.Equal(hBase.GeometryHash, hWp.GeometryHash);
            Assert.NotEqual(hBase.MetaHash, hWp.MetaHash);

            // Excluding annotation write_parameters restores the base MetaHash.
            var hWpExcluded = ElementTracker.ComputeHashes(withWriteParams, includeAnnotationWriteParams: false);
            Assert.Equal(hBase.MetaHash, hWpExcluded.MetaHash);

            // Changing parameters alters MetaHash & FullHash, leaving GeometryHash intact.
            var withChangedParam = new Dictionary<string, object>(baseEl, StringComparer.Ordinal)
            {
                ["parameters"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["Mark"] = "W-02" }
            };
            var hParam = ElementTracker.ComputeHashes(withChangedParam);
            Assert.Equal(hBase.GeometryHash, hParam.GeometryHash);
            Assert.NotEqual(hBase.MetaHash, hParam.MetaHash);
            Assert.NotEqual(hBase.FullHash, hParam.FullHash);

            // Changing geometry alters GeometryHash & FullHash, leaving MetaHash intact.
            var withChangedGeom = new Dictionary<string, object>(baseEl, StringComparer.Ordinal)
            {
                ["height"] = 3600.0
            };
            var hGeom = ElementTracker.ComputeHashes(withChangedGeom);
            Assert.NotEqual(hBase.GeometryHash, hGeom.GeometryHash);
            Assert.Equal(hBase.MetaHash, hGeom.MetaHash);
            Assert.NotEqual(hBase.FullHash, hGeom.FullHash);
        }

        [Fact]
        public void ElementTracker_ComputeHashes_NonFiniteDoublesNormalizeToNull()
        {
            var withNan = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "wall/nan",
                ["kind"] = "wall",
                ["a"] = double.NaN,
                ["b"] = double.PositiveInfinity,
                ["c"] = double.NegativeInfinity
            };
            var withNulls = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "wall/nan",
                ["kind"] = "wall",
                ["a"] = null,
                ["b"] = null,
                ["c"] = null
            };

            Assert.Equal(
                ElementTracker.ComputeHashes(withNulls).Encoded,
                ElementTracker.ComputeHashes(withNan).Encoded);
        }

        [Fact]
        public void ElementTracker_GetOrComputeContentHash_RespectsValidExplicitHashAndRecomputesInvalid()
        {
            var el = BuildGoldenElementDict();
            Assert.Equal(GoldenExpectedFullHash, ElementTracker.GetOrComputeContentHash(el));

            // Valid explicit 64-char hex (even uppercase) is respected and lowercased.
            string explicitHex = new string('A', 64);
            el["content_hash"] = explicitHex;
            Assert.Equal(explicitHex.ToLowerInvariant(), ElementTracker.GetOrComputeContentHash(el));

            // Invalid/short content_hash is ignored and recomputed canonically.
            el["content_hash"] = "not-a-valid-sha256";
            Assert.Equal(GoldenExpectedFullHash, ElementTracker.GetOrComputeContentHash(el));
        }

        [Fact]
        public void ElementTracker_ParseStoredHash_HandlesV2LegacyMalformedAndEmpty()
        {
            string rawV2 = $"  V2:{GoldenExpectedFullHash.ToUpperInvariant()}:{GoldenExpectedGeomHash.ToUpperInvariant()}:{GoldenExpectedMetaHash.ToUpperInvariant()}  ";
            var parsedV2 = ElementTracker.ParseStoredHash(rawV2);
            Assert.True(parsedV2.IsV2);
            Assert.Equal(GoldenExpectedFullHash, parsedV2.FullHash);
            Assert.Equal(GoldenExpectedGeomHash, parsedV2.GeometryHash);
            Assert.Equal(GoldenExpectedMetaHash, parsedV2.MetaHash);
            Assert.Equal(
                $"v2:{GoldenExpectedFullHash}:{GoldenExpectedGeomHash}:{GoldenExpectedMetaHash}",
                parsedV2.Encoded);

            // Legacy 64-char hex hash
            var legacy = ElementTracker.ParseStoredHash(GoldenExpectedFullHash.ToUpperInvariant());
            Assert.False(legacy.IsV2);
            Assert.Equal(GoldenExpectedFullHash, legacy.FullHash);
            Assert.Null(legacy.GeometryHash);
            Assert.Null(legacy.MetaHash);

            // Malformed v2 falls back to legacy handling (IsV2 == false)
            var malformed = ElementTracker.ParseStoredHash("v2:abc:def:ghi");
            Assert.False(malformed.IsV2);
            Assert.Equal("v2:abc:def:ghi", malformed.FullHash);
            Assert.Null(malformed.GeometryHash);

            // Empty / null / whitespace
            foreach (var empty in new[] { null, "", "   " })
            {
                var parsedEmpty = ElementTracker.ParseStoredHash(empty);
                Assert.False(parsedEmpty.IsV2);
                Assert.Equal(string.Empty, parsedEmpty.FullHash);
                Assert.Equal(string.Empty, parsedEmpty.Encoded);
                Assert.Null(parsedEmpty.GeometryHash);
                Assert.Null(parsedEmpty.MetaHash);
            }
        }

        [Fact]
        public void ElementTracker_HasAnnotationColors_And_HasWriteParameters()
        {
            Assert.False(ElementTracker.HasAnnotationColors(null));
            Assert.False(ElementTracker.HasWriteParameters(null));

            var emptyEl = new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "w/1" };
            Assert.False(ElementTracker.HasAnnotationColors(emptyEl));
            Assert.False(ElementTracker.HasWriteParameters(emptyEl));

            // Incomplete color_rgb (2 elements) and empty write_parameters ({}) must return false.
            var malformedAnns = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["annotations"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["color_rgb"] = new List<object> { 255, 0 },
                        ["write_parameters"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    }
                }
            };
            Assert.False(ElementTracker.HasAnnotationColors(malformedAnns));
            Assert.False(ElementTracker.HasWriteParameters(malformedAnns));

            // Golden element has valid 3-channel color_rgb and non-empty write_parameters.
            var golden = BuildGoldenElementDict();
            Assert.True(ElementTracker.HasAnnotationColors(golden));
            Assert.True(ElementTracker.HasWriteParameters(golden));
        }

        [Fact]
        public void Arc106_TryResolveRotationRadFromSources_FallsBackGracefullyWithoutThrowing()
        {
            // 1. Primary LocationPoint.Rotation succeeds
            Assert.True(SyncEngine.TryResolveRotationRadFromSources(
                readLocationRotation: () => Math.PI / 4.0,
                readTransformBasisX: () => (1.0, 0.0, 0.0),
                readHandOrientation: () => (1.0, 0.0, 0.0),
                out double r1,
                out string s1));
            Assert.Equal(Math.PI / 4.0, r1, 6);
            Assert.Equal("location_point", s1);

            // 2. LocationPoint.Rotation throws Revit InvalidOperationException -> falls back to GetTransform().BasisX
            Assert.True(SyncEngine.TryResolveRotationRadFromSources(
                readLocationRotation: () => throw new InvalidOperationException("Unable to extract rotation from family instance."),
                readTransformBasisX: () => (0.0, 1.0, 0.0),
                readHandOrientation: () => (1.0, 0.0, 0.0),
                out double r2,
                out string s2));
            Assert.Equal(Math.PI / 2.0, r2, 6);
            Assert.Equal("transform_basis_x", s2);

            // 3. LocationPoint.Rotation throws and BasisX is vertical (zero XY projection) -> falls back to HandOrientation
            Assert.True(SyncEngine.TryResolveRotationRadFromSources(
                readLocationRotation: () => throw new InvalidOperationException("Unable to extract rotation from family instance."),
                readTransformBasisX: () => (0.0, 0.0, 1.0),
                readHandOrientation: () => (-1.0, 0.0, 0.0),
                out double r3,
                out string s3));
            Assert.Equal(Math.PI, r3, 6);
            Assert.Equal("hand_orientation", s3);

            // 4. All three fail or are vertical -> returns false without throwing
            Assert.False(SyncEngine.TryResolveRotationRadFromSources(
                readLocationRotation: () => throw new InvalidOperationException("Unable to extract rotation from family instance."),
                readTransformBasisX: () => throw new InvalidOperationException("No transform"),
                readHandOrientation: () => (0.0, 0.0, -1.0),
                out double r4,
                out string s4));
            Assert.Equal(0.0, r4, 6);
            Assert.Equal("unavailable", s4);
        }

        [Fact]
        public void Arc111_ColumnTopOffset_ApplyAndPullHelpers()
        {
            // 1. Apply: top_level bound with negative top_offset (-250 mm in feet) -> targetTopOff = topOffsetFt (NOT 0!)
            double neg250Ft = -250.0 / 304.8;
            var (hasTop1, off1) = BimBuilder.ComputeVerticalColumnTopTarget(
                hasTopLevel: true,
                baseOffsetFt: -150.0 / 304.8,
                topOffsetFt: neg250Ft,
                heightFt: 3000.0 / 304.8);
            Assert.True(hasTop1);
            Assert.Equal(neg250Ft, off1, 6);

            // 2. Apply: legacy IR with top_level bound and omitted top_offset (0.0) -> targetTopOff = 0.0
            var (hasTop2, off2) = BimBuilder.ComputeVerticalColumnTopTarget(
                hasTopLevel: true,
                baseOffsetFt: 0.0,
                topOffsetFt: 0.0,
                heightFt: 3000.0 / 304.8);
            Assert.True(hasTop2);
            Assert.Equal(0.0, off2, 6);

            // 3. Apply: unconnected column (no top_level) -> uses baseOffsetFt + heightFt
            var (hasTop3, off3) = BimBuilder.ComputeVerticalColumnTopTarget(
                hasTopLevel: false,
                baseOffsetFt: -0.5,
                topOffsetFt: -1.0,
                heightFt: 12.0);
            Assert.True(hasTop3);
            Assert.Equal(11.5, off3, 6);

            // 4. Pull: top_level + top_offset emitted together
            var pulled = new Dictionary<string, object>(StringComparer.Ordinal);
            SyncEngine.ApplyPulledColumnTopFields(pulled, "Level 2", -250.0);
            Assert.Equal("Level 2", pulled["top_level"]);
            Assert.Equal(-250.0, Assert.IsType<double>(pulled["top_offset"]), 6);

            // 5. Pull: no top_level and zero offset -> neither field emitted
            var pulledNone = new Dictionary<string, object>(StringComparer.Ordinal);
            SyncEngine.ApplyPulledColumnTopFields(pulledNone, null, 0.0);
            Assert.False(pulledNone.ContainsKey("top_level"));
            Assert.False(pulledNone.ContainsKey("top_offset"));
        }

        [Fact]
        public void Arc113_ResolveParameterWithStrategies_SupportsBipPrefixAndEnglishIfcFallbacks()
        {
            var builtins = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
            {
                ["IFC_EXPORT_ELEMENT_AS"] = "bip:IFC_EXPORT_ELEMENT_AS",
                ["IFC_EXPORT_ELEMENT_TYPE_AS"] = "bip:IFC_EXPORT_ELEMENT_TYPE_AS",
                ["IFC_EXPORT_PREDEFINEDTYPE"] = "bip:IFC_EXPORT_PREDEFINEDTYPE",
                ["IFC_EXPORT_PREDEFINEDTYPE_TYPE"] = "bip:IFC_EXPORT_PREDEFINEDTYPE_TYPE",
                ["ALL_MODEL_MARK"] = "bip:ALL_MODEL_MARK"
            };
            var localizedDisplay = new Dictionary<string, string>(StringComparer.Ordinal)
            {
                ["Экспорт в IFC как"] = "display:ru_ifc_as",
                ["Марка"] = "display:ru_mark"
            };
            Guid sampleGuid = new Guid("11111111-2222-3333-4444-555555555555");

            string Resolve(string name, object val = null) =>
                BimBuilder.ResolveParameterWithStrategies(
                    name,
                    val,
                    lookupByBuiltInName: k => builtins.TryGetValue(k, out var v) ? v : null,
                    lookupByGuid: g => g == sampleGuid ? "guid:matched" : null,
                    lookupByDisplayName: n => localizedDisplay.TryGetValue(n, out var v) ? v : null);

            // 1. Explicit bip: prefix resolves BuiltInParameter regardless of Revit UI language
            Assert.Equal("bip:IFC_EXPORT_ELEMENT_AS", Resolve("bip:IFC_EXPORT_ELEMENT_AS"));
            Assert.Equal("bip:IFC_EXPORT_ELEMENT_TYPE_AS", Resolve("BIP:ifc_export_element_type_as"));

            // 2. Structured dict with "bip" key resolves BuiltInParameter even when display key is localized/arbitrary
            var bipDict = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["bip"] = "IFC_EXPORT_PREDEFINEDTYPE",
                ["value"] = "STRAIGHT_RUN_STAIR"
            };
            Assert.Equal("bip:IFC_EXPORT_PREDEFINEDTYPE", Resolve("CustomLabel", bipDict));

            // 3. Unknown explicit bip: returns null strictly (does not fall through to display lookup)
            Assert.Null(Resolve("bip:NON_EXISTENT_BIP"));

            // 4. Invalid / numeric bip tokens are rejected by TryExtractBuiltInParameterName
            Assert.False(BimBuilder.TryExtractBuiltInParameterName("bip:INVALID", null, out _));
            Assert.False(BimBuilder.TryExtractBuiltInParameterName("bip:-1019001", null, out _));
            Assert.False(BimBuilder.TryExtractBuiltInParameterName("bip:12345", null, out _));

            // 5. Shared GUID lookup still works
            Assert.Equal("guid:matched", Resolve("guid:11111111-2222-3333-4444-555555555555"));

            // 6. Localized Russian display name still works
            Assert.Equal("display:ru_ifc_as", Resolve("Экспорт в IFC как"));

            // 7. English fallback maps "Export to IFC As" / "Export Type to IFC As" / "Mark" to BuiltInParameter on Russian Revit
            Assert.Equal("bip:IFC_EXPORT_ELEMENT_AS", Resolve("Export to IFC As"));
            Assert.Equal("bip:IFC_EXPORT_ELEMENT_TYPE_AS", Resolve("Export Type to IFC As"));
            Assert.Equal("bip:ALL_MODEL_MARK", Resolve("Mark"));
        }

        [Fact]
        public void Arc113_IfcExportSpec_ExtractDiffWarnAndPullRoundtrip()
        {
            // 1. Legacy IR without extensions.ifc -> empty spec, no diff, pull emits no empty extensions
            var legacyEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "wall/legacy",
                ["kind"] = "wall"
            };
            var legacySpec = BimBuilder.ExtractIfcExportSpec(legacyEl);
            Assert.False(legacySpec.HasAny);
            Assert.False(BimBuilder.HasIfcExportDiff(legacySpec, null, null, null, null));

            var pulledLegacy = new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "wall/legacy" };
            SyncEngine.ApplyPulledIfcExtensions(pulledLegacy, null, "", "   ", null);
            Assert.False(pulledLegacy.ContainsKey("extensions"));

            // 2. Full extensions.ifc extraction (class, type_class, predefined_type, type_predefined_type)
            var ifcEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "gm/stair_01",
                ["kind"] = "family_instance",
                ["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["ifc"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["class"] = "  IfcStair  ",
                        ["type_class"] = "IfcStairType",
                        ["predefined_type"] = "STRAIGHT_RUN_STAIR",
                        ["type_predefined_type"] = "STRAIGHT_RUN_STAIR"
                    }
                }
            };
            var spec = BimBuilder.ExtractIfcExportSpec(ifcEl);
            Assert.True(spec.HasAny);
            Assert.Equal("IfcStair", spec.ElementClass);
            Assert.Equal("IfcStairType", spec.TypeClass);
            Assert.Equal("STRAIGHT_RUN_STAIR", spec.PredefinedType);
            Assert.Equal("STRAIGHT_RUN_STAIR", spec.TypePredefinedType);

            // 3. Diff detection: identical values -> false; changed class -> true
            Assert.False(BimBuilder.HasIfcExportDiff(spec, "IfcStair", "IfcStairType", "STRAIGHT_RUN_STAIR", "STRAIGHT_RUN_STAIR"));
            Assert.True(BimBuilder.HasIfcExportDiff(spec, "IfcBuildingElementProxy", "IfcStairType", "STRAIGHT_RUN_STAIR", "STRAIGHT_RUN_STAIR"));
            Assert.True(BimBuilder.HasIfcExportDiff(spec, "IfcStair", "", "STRAIGHT_RUN_STAIR", "STRAIGHT_RUN_STAIR"));

            // 4. Optional top-level ifc_class fallback
            var topLevelEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "gm/curtain_01",
                ["ifc_class"] = "IfcCurtainWall"
            };
            Assert.Equal("IfcCurtainWall", BimBuilder.ExtractIfcExportSpec(topLevelEl).ElementClass);

            // 5. OST_GenericModel missing IFC class warning logic
            Assert.True(BimBuilder.ShouldWarnGenericModelMissingIfcClass(isGenericModelCategory: true, instanceIfcClass: null, typeIfcClass: ""));
            Assert.False(BimBuilder.ShouldWarnGenericModelMissingIfcClass(isGenericModelCategory: true, instanceIfcClass: "IfcStair", typeIfcClass: null));
            Assert.False(BimBuilder.ShouldWarnGenericModelMissingIfcClass(isGenericModelCategory: true, instanceIfcClass: null, typeIfcClass: "IfcRailing"));
            Assert.False(BimBuilder.ShouldWarnGenericModelMissingIfcClass(isGenericModelCategory: false, instanceIfcClass: null, typeIfcClass: null));

            // 6. Pull roundtrip into extensions.ifc while preserving existing sibling extension keys
            var pulled = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "gm/stair_01",
                ["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["custom_tag"] = "keep_me"
                }
            };
            SyncEngine.ApplyPulledIfcExtensions(pulled, "IfcStair", "IfcStairType", "STRAIGHT_RUN_STAIR", null);
            var extOut = Assert.IsType<Dictionary<string, object>>(pulled["extensions"]);
            Assert.Equal("keep_me", extOut["custom_tag"]);
            var ifcOut = Assert.IsType<Dictionary<string, object>>(extOut["ifc"]);
            Assert.Equal("IfcStair", ifcOut["class"]);
            Assert.Equal("IfcStairType", ifcOut["type_class"]);
            Assert.Equal("STRAIGHT_RUN_STAIR", ifcOut["predefined_type"]);
            Assert.False(ifcOut.ContainsKey("type_predefined_type"));
        }

        [Fact]
        public void Arc115_UnhostedPlacementZ_SubtractedByLevelElevation_AcrossZeroPositiveNegativeLevels()
        {
            const double mm = 1.0 / 304.8;

            // 1. Level at 0 -> Z unchanged (target 500mm -> placeZ 500mm -> final 0 + 500 = 500mm)
            double placeZero = BimBuilder.ComputeUnhostedPlacementZFt(500.0 * mm, 0.0);
            Assert.Equal(500.0 * mm, placeZero, 6);
            Assert.Equal(500.0 * mm, 0.0 + placeZero, 6);

            // 2. Positive level (+3600mm), target at +4100mm -> placeZ = +500mm -> final 3600 + 500 = 4100mm (no double Z!)
            double placePos = BimBuilder.ComputeUnhostedPlacementZFt(4100.0 * mm, 3600.0 * mm);
            Assert.Equal(500.0 * mm, placePos, 6);
            Assert.Equal(4100.0 * mm, 3600.0 * mm + placePos, 6);

            // 3. Negative level (-3000mm), target at -2800mm -> placeZ = +200mm -> final -3000 + 200 = -2800mm
            double placeNeg = BimBuilder.ComputeUnhostedPlacementZFt(-2800.0 * mm, -3000.0 * mm);
            Assert.Equal(200.0 * mm, placeNeg, 6);
            Assert.Equal(-2800.0 * mm, -3000.0 * mm + placeNeg, 6);

            // 4. No level -> absolute Z preserved
            Assert.Equal(4100.0 * mm, BimBuilder.ComputeUnhostedPlacementZFt(4100.0 * mm, null), 6);

            // 5. Post-Regenerate drift verification (0.5mm tolerance)
            var (okExceeds, okDist, _, _, _) = BimBuilder.EvaluatePointPlacementDeviationMm(
                (10.0, 20.0, 4100.0 * mm),
                (10.0, 20.0, 4100.2 * mm),
                0.5);
            Assert.False(okExceeds);
            Assert.Equal(0.2, okDist, 2);

            var (badExceeds, badDist, _, _, badDz) = BimBuilder.EvaluatePointPlacementDeviationMm(
                (10.0, 20.0, 4100.0 * mm),
                (10.0, 20.0, 7700.0 * mm),
                0.5);
            Assert.True(badExceeds);
            Assert.Equal(3600.0, badDist, 1);
            Assert.Equal(3600.0, badDz, 1);
        }

        [Fact]
        public void ExtrusionInitialEnd_IsNeverZero_WhenFormTopLiesOnSketchPlane()
        {
            const double mm = 1.0 / 304.8;
            double tol = 0.8 * mm;
            Assert.Equal(20.0 * mm, BimBuilder.ComputeInitialExtrusionEndFt(-20.0 * mm, 0.0, tol), 9);
            Assert.Equal(3040.0 * mm, BimBuilder.ComputeInitialExtrusionEndFt(0.0, 3040.0 * mm, tol), 9);
            Assert.Equal(-10.0 * mm, BimBuilder.ComputeInitialExtrusionEndFt(-30.0 * mm, -10.0 * mm, tol), 9);
        }

        [Fact]
        public void Arc116_VerticalColumn_BaseOffset_SectionOrientation_And_Verification()
        {
            const double mm = 1.0 / 304.8;

            // 1. Base offset derived from base_point.Z - level.Elevation (negative, positive, zero, explicit fallback)
            Assert.Equal(-300.0 * mm, BimBuilder.ComputeVerticalColumnBaseOffsetFt(-300.0 * mm, 0.0, null), 6);
            Assert.Equal(-200.0 * mm, BimBuilder.ComputeVerticalColumnBaseOffsetFt(3400.0 * mm, 3600.0 * mm, null), 6);
            Assert.Equal(-500.0 * mm, BimBuilder.ComputeVerticalColumnBaseOffsetFt(3600.0 * mm, 3600.0 * mm, -500.0 * mm), 6);

            // 2. Expected section parsing from width_mm/depth_mm and from type_name
            var colExplicit = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["width_mm"] = 600.0,
                ["depth_mm"] = 300.0
            };
            var sec1 = BimBuilder.ResolveColumnExpectedSectionMm(colExplicit);
            Assert.True(sec1.HasValue);
            Assert.Equal(600.0, sec1.Value.WidthMm, 3);
            Assert.Equal(300.0, sec1.Value.DepthMm, 3);

            var colFromName = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type_name"] = "Rectangular 600 x 300"
            };
            var sec2 = BimBuilder.ResolveColumnExpectedSectionMm(colFromName);
            Assert.True(sec2.HasValue);
            Assert.Equal(600.0, sec2.Value.WidthMm, 3);
            Assert.Equal(300.0, sec2.Value.DepthMm, 3);

            // 3. Orientation alignment: aligned family -> 0 deg; transposed family -> 90 deg; square -> 0 deg
            Assert.Equal(0.0, BimBuilder.ComputeColumnSectionOrientationOffsetDeg(600, 300, 600, 300), 6);
            Assert.Equal(90.0, BimBuilder.ComputeColumnSectionOrientationOffsetDeg(600, 300, 300, 600), 6);
            Assert.Equal(0.0, BimBuilder.ComputeColumnSectionOrientationOffsetDeg(400, 400, 400, 400), 6);

            // 4. Rotated plan bbox extents at 0, 90, 37 deg
            var (s0x, s0y) = BimBuilder.ComputeRotatedRectPlanExtentsMm(600, 300, 0);
            Assert.Equal(600.0, s0x, 2);
            Assert.Equal(300.0, s0y, 2);
            var (s90x, s90y) = BimBuilder.ComputeRotatedRectPlanExtentsMm(600, 300, 90);
            Assert.Equal(300.0, s90x, 2);
            Assert.Equal(600.0, s90y, 2);
            var (s37x, s37y) = BimBuilder.ComputeRotatedRectPlanExtentsMm(600, 300, 37);
            Assert.True(s37x > 650.0 && s37y > 590.0);

            // 5. Post-Regenerate drift verification catches XY flyaway, base_offset loss, and transposed section
            var (ok, _, _, _, _) = BimBuilder.EvaluateColumnPlacementDeviationMm(
                (5000 * mm, 2000 * mm, -300 * mm, 3400 * mm),
                (5000.1 * mm, 2000 * mm, -300 * mm, 3400 * mm),
                (300.0, 600.0),
                (300.5, 599.8));
            Assert.False(ok);

            var (badBase, _, baseZDrift, _, _) = BimBuilder.EvaluateColumnPlacementDeviationMm(
                (5000 * mm, 2000 * mm, -300 * mm, 3400 * mm),
                (5000 * mm, 2000 * mm, 0.0, 3400 * mm));
            Assert.True(badBase);
            Assert.Equal(300.0, baseZDrift, 1);

            var (badSpan, _, _, _, spanDrift) = BimBuilder.EvaluateColumnPlacementDeviationMm(
                (5000 * mm, 2000 * mm, 0.0, 3600 * mm),
                (5000 * mm, 2000 * mm, 0.0, 3600 * mm),
                (300.0, 600.0),
                (600.0, 300.0));
            Assert.True(badSpan);
            Assert.Equal(300.0, spanDrift, 1);
        }

        [Fact]
        public void Arc117_WallJoinEndsPolicy_And_AxisDriftVerification()
        {
            const double mm = 1.0 / 304.8;

            // 1. New wall without join_ends -> defaults to (false, false) (disallow auto-join for exact IR axes)
            var plainWall = new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "wall/1" };
            Assert.Equal((false, false), BimBuilder.ResolveWallJoinEnds(plainWall, null, null));

            // 2. Existing wall without join_ends -> preserves existing join flags on update (idempotent)
            Assert.Equal((true, false), BimBuilder.ResolveWallJoinEnds(plainWall, true, false));
            Assert.Equal((false, false), BimBuilder.ResolveWallJoinEnds(plainWall, false, false));

            // 3. Explicit join_ends: true overrides both creation and update
            var joinTrue = new Dictionary<string, object>(StringComparer.Ordinal) { ["join_ends"] = true };
            Assert.Equal((true, true), BimBuilder.ResolveWallJoinEnds(joinTrue, null, null));
            Assert.Equal((true, true), BimBuilder.ResolveWallJoinEnds(joinTrue, false, false));

            // 4. Explicit join_ends: false overrides even an existing joined wall
            var joinFalse = new Dictionary<string, object>(StringComparer.Ordinal) { ["join_ends"] = false };
            Assert.Equal((false, false), BimBuilder.ResolveWallJoinEnds(joinFalse, true, true));

            // 5. Post-Regenerate curve deviation verification (0.5mm tolerance)
            var (ok, okMax, _, _, _) = BimBuilder.EvaluateWallCurveDeviationMm(
                (0, 0, 0), (5000 * mm, 0, 0),
                (0.2 * mm, 0, 0), (5000.1 * mm, 0, 0),
                (2500 * mm, 0, 0), (2500.1 * mm, 0, 0));
            Assert.False(ok);
            Assert.True(okMax <= 0.5);

            var (shifted, maxShift, d0, d1, dm) = BimBuilder.EvaluateWallCurveDeviationMm(
                (0, 0, 0), (5000 * mm, 0, 0),
                (0, 85 * mm, 0), (5100 * mm, 85 * mm, 0),
                (2500 * mm, 0, 0), (2550 * mm, 85 * mm, 0));
            Assert.True(shifted);
            Assert.True(maxShift > 130.0);
            Assert.Equal(85.0, d0, 1);
            Assert.True(d1 > 130.0);
            Assert.True(dm > 95.0);
        }

        [Fact]
        public void Arc118_FamilyMaterialResolution_EmptyFamilyError_And_PostBuildAudit()
        {
            // 1. ResolveFormMaterialName resolves material_param via typeValues & paramDefs default, plus fallback_mesh.material
            var paramDefs = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["name"] = "Panel Mat", ["default"] = "Oak Default" }
            };
            var typeVals = new Dictionary<string, object>(StringComparer.Ordinal) { ["Panel Mat"] = "Walnut Type" };
            var formWithParam = new Dictionary<string, object>(StringComparer.Ordinal) { ["material_param"] = "Panel Mat" };

            Assert.Equal("Walnut Type", BimBuilder.ResolveFormMaterialName(formWithParam, null, typeVals, paramDefs, out string mp1));
            Assert.Equal("Panel Mat", mp1);

            Assert.Equal("Oak Default", BimBuilder.ResolveFormMaterialName(formWithParam, null, null, paramDefs, out string mp2));
            Assert.Equal("Panel Mat", mp2);

            var meshWithMat = new Dictionary<string, object>(StringComparer.Ordinal) { ["material"] = "Glass Clear" };
            Assert.Equal("Glass Clear", BimBuilder.ResolveFormMaterialName(new Dictionary<string, object>(StringComparer.Ordinal), meshWithMat, null, null, out string mp3));
            Assert.Null(mp3);

            // 2. ResolveTier3FallbackMaterialName falls back from baked geomEl -> parametric.forms material_param
            var famDef = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["parametric"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["forms"] = new List<object> { formWithParam }
                }
            };
            var bakedNoMat = new Dictionary<string, object>(StringComparer.Ordinal) { ["mesh"] = new Dictionary<string, object>(StringComparer.Ordinal) };
            Assert.Equal("Walnut Type", BimBuilder.ResolveTier3FallbackMaterialName(famDef, bakedNoMat, typeVals, paramDefs, out string mp4));
            Assert.Equal("Panel Mat", mp4);

            // 3. ComputeMeshVolumeM3 on a 1000x1000x1000mm unit cube == 1.0 m^3
            var unitCube = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["vertices"] = new List<object>
                {
                    new List<object> { 0, 0, 0 }, new List<object> { 1000, 0, 0 },
                    new List<object> { 1000, 1000, 0 }, new List<object> { 0, 1000, 0 },
                    new List<object> { 0, 0, 1000 }, new List<object> { 1000, 0, 1000 },
                    new List<object> { 1000, 1000, 1000 }, new List<object> { 0, 1000, 1000 }
                },
                ["faces"] = new List<object>
                {
                    new List<object> { 0, 3, 2 }, new List<object> { 0, 2, 1 },
                    new List<object> { 4, 5, 6 }, new List<object> { 4, 6, 7 },
                    new List<object> { 0, 1, 5 }, new List<object> { 0, 5, 4 },
                    new List<object> { 1, 2, 6 }, new List<object> { 1, 6, 5 },
                    new List<object> { 2, 3, 7 }, new List<object> { 2, 7, 6 },
                    new List<object> { 3, 0, 4 }, new List<object> { 3, 4, 7 }
                }
            };
            Assert.Equal(1.0, BimBuilder.ComputeMeshVolumeM3(unitCube, 0.001), 4);

            // 4. Empty family (0 solids) MUST be classified as build error (IsEmptyError == true)
            var (emptyErr, _) = BimBuilder.EvaluateCompiledFamilyAudit("fam/empty", 2, 0, 0.5, 0.0, 2, 0, 0, 0);
            Assert.True(emptyErr);

            // 5. Partial solids / volume mismatch / missing material emit structured warnings (not empty error)
            var (partialErr, warns) = BimBuilder.EvaluateCompiledFamilyAudit("fam/partial", 3, 2, 1.0, 0.4, 2, 1, 0, 0);
            Assert.False(partialErr);
            Assert.Equal(3, warns.Count);

            // 6. Exact match -> no error, no warnings
            var (cleanErr, cleanWarns) = BimBuilder.EvaluateCompiledFamilyAudit("fam/clean", 2, 2, 1.0, 1.02, 2, 2, 0, 0);
            Assert.False(cleanErr);
            Assert.Empty(cleanWarns);
        }

        [Fact]
        public void Arc120_RollbackException_IncludesFailuresAndSyncKeys_And_MonitoredElementWarning()
        {
            var capturedErrors = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "revit_failure_preprocessor",
                    ["severity"] = "error",
                    ["failure_id"] = "12345678-1111-2222-3333-444444444444",
                    ["message"] = "Level elevation cannot be modified while monitored.",
                    ["element_ids"] = new List<long> { 9001L, 9002L },
                    ["action"] = "rollback_required"
                }
            };

            var ex = BatchTransactionContext.BuildRollbackException(
                "RolledBack",
                capturedErrors,
                id => id == 9001L ? "level/L2" : null);

            Assert.Equal("REVIT_TRANSACTION_ROLLED_BACK", ex.ErrorCode);
            Assert.Contains("Level elevation cannot be modified while monitored.", ex.Message);
            Assert.Contains("level/L2", ex.Message);
            Assert.Equal("RolledBack", ex.Context["transaction_status"]);

            var failures = Assert.IsType<List<Dictionary<string, object>>>(ex.Context["failures"]);
            Assert.Single(failures);
            Assert.Equal("12345678-1111-2222-3333-444444444444", failures[0]["failure_id"]);
            Assert.Equal("level/L2", failures[0]["sync_key"]);
            var syncKeys = Assert.IsType<List<string>>(failures[0]["sync_keys"]);
            Assert.Contains("level/L2", syncKeys);

            // Monitored element pre-write warning
            var warn = SyncEngine.BuildMonitoredElementWarning("level/L2", "level", 9001L, "Level 2", new List<long> { 500L });
            Assert.Equal("MONITORED_LINK_ELEMENT", warn["code"]);
            Assert.Equal("level/L2", warn["sync_key"]);
            Assert.Equal(9001L, warn["element_id"]);
            Assert.Contains("IsMonitoringLinkElement", Assert.IsType<string>(warn["message"]));
        }

        [Fact]
        public void Arc119_ApplyProgressTracker_And_HonestTimeoutOutcome()
        {
            // 1. Timed out while still queued (never started in Revit UI thread)
            var queuedOutcome = ApplyProgressTracker.BuildTimeoutOutcome(120000, started: false, completed: false, null);
            Assert.Equal("REVIT_UI_TIMEOUT", queuedOutcome.ErrorCode);
            Assert.True(queuedOutcome.Retryable);
            var qStatus = Assert.IsType<Dictionary<string, object>>(queuedOutcome.ErrorContext["timeout_status"]);
            Assert.False(Assert.IsType<bool>(qStatus["started"]));
            Assert.False(Assert.IsType<bool>(qStatus["still_running_in_revit"]));
            Assert.Equal(0, Assert.IsType<int>(qStatus["committed_elements"]));
            Assert.False(Assert.IsType<bool>(qStatus["rolled_back"]));

            // 2. Timed out mid-apply -> reports phase, in-flight count, still_running_in_revit=true, and cancellation_requested=true
            var tracker = new ApplyProgressTracker();
            tracker.SetTotals(120, 520);
            tracker.SetPhase("elements");
            tracker.SetFamiliesProcessed(120);
            tracker.SetElementsProcessed(210);
            tracker.RequestCancel();

            var snap = tracker.ToSnapshot(started: true, completed: false);
            var runningOutcome = ApplyProgressTracker.BuildTimeoutOutcome(120000, started: true, completed: false, snap);
            Assert.Equal("REVIT_UI_TIMEOUT", runningOutcome.ErrorCode);
            Assert.Contains("elements", runningOutcome.ErrorMessage);
            Assert.Contains("still_running_in_revit=True", runningOutcome.ErrorMessage);
            var rStatus = Assert.IsType<Dictionary<string, object>>(runningOutcome.ErrorContext["timeout_status"]);
            Assert.True(Assert.IsType<bool>(rStatus["still_running_in_revit"]));
            Assert.True(Assert.IsType<bool>(rStatus["cancellation_requested"]));
            Assert.Equal(120, Assert.IsType<int>(rStatus["families_processed"]));
            Assert.Equal(210, Assert.IsType<int>(rStatus["in_flight_elements"]));
            Assert.Equal(0, Assert.IsType<int>(rStatus["committed_elements"]));
            Assert.False(Assert.IsType<bool>(rStatus["rolled_back"]));

            // 3. After cooperative rollback finishes -> rolled_back=true, still_running_in_revit=false
            tracker.MarkRolledBack();
            var rbSnap = tracker.ToSnapshot(started: true, completed: true);
            Assert.False(Assert.IsType<bool>(rbSnap["still_running_in_revit"]));
            Assert.True(Assert.IsType<bool>(rbSnap["rolled_back"]));
            Assert.Equal(0, Assert.IsType<int>(rbSnap["committed_elements"]));
        }

        [Fact]
        public void Arc121_LevelProjectElevationOffset_And_GridNameAdoptionOrConflict()
        {
            const double mm = 1.0 / 304.8;

            // 1. Project Base Point at +500mm: existing level at internal Z=3500mm reports Elevation=3000mm.
            //    Target internal Z=4000mm must write Level.Elevation=3500mm (so ProjectElevation becomes 4000mm).
            double propFor4000 = BimBuilder.ComputeTargetLevelElevationPropertyFt(
                targetInternalZFt: 4000.0 * mm,
                currentProjectElevationFt: 3500.0 * mm,
                currentElevationPropFt: 3000.0 * mm);
            Assert.Equal(3500.0 * mm, propFor4000, 6);

            // 2. Newly created level shifted +500mm by PBP (landed at ProjectElevation=3500, Elevation=3000) ->
            //    correcting back to target internal Z=3000mm writes Elevation=2500mm.
            double propCorrected = BimBuilder.ComputeTargetLevelElevationPropertyFt(
                targetInternalZFt: 3000.0 * mm,
                currentProjectElevationFt: 3500.0 * mm,
                currentElevationPropFt: 3000.0 * mm);
            Assert.Equal(2500.0 * mm, propCorrected, 6);

            // 3. Zero PBP -> unchanged
            Assert.Equal(3000.0 * mm, BimBuilder.ComputeTargetLevelElevationPropertyFt(3000.0 * mm, 0.0, 0.0), 6);

            // 4. Grid matching: same axis line (even reversed or different length) -> match -> adopt
            Assert.True(BimBuilder.GridLinesMatchInPlan((0, 0), (0, 20), (0, 25), (0, -5)));
            Assert.Equal("adopt", BimBuilder.ClassifyNamedGridAdoption(hasNamedGrid: true, geometryMatches: true));

            // 5. Grid conflict: same name, shifted axis -> no match -> conflict (never delete foreign grid)
            Assert.False(BimBuilder.GridLinesMatchInPlan((0, 0), (0, 20), (6.0, 0), (6.0, 20)));
            Assert.False(BimBuilder.GridLinesMatchInPlan((0, 0), (0, 20), (0, 0), (20, 0)));
            Assert.Equal("conflict", BimBuilder.ClassifyNamedGridAdoption(hasNamedGrid: true, geometryMatches: false));
            Assert.Equal("create", BimBuilder.ClassifyNamedGridAdoption(hasNamedGrid: false, geometryMatches: false));

            // 6. Arc grid matching
            Assert.True(BimBuilder.GridArcsMatchInPlan((0, 0), 10.0, (0, 0), 10.0));
            Assert.False(BimBuilder.GridArcsMatchInPlan((0, 0), 10.0, (0, 0), 12.0));
        }

        [Fact]
        public void Arc123_BlendEvaluation_DistinctTopBottomElevations_CurvesAndDiagnostics()
        {
            var vars = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase)
            {
                ["H"] = 1000.0
            };

            // 1. Blend with lines + 180° circular arc on XY
            var blendArcFd = new Dictionary<string, object>
            {
                ["id"] = "form_blend_arc",
                ["kind"] = "blend",
                ["plane"] = "xy",
                ["from"] = 100.0,
                ["to"] = "100 + H",
                ["bottom_curves"] = new List<object>
                {
                    new Dictionary<string, object> { ["type"] = "line", ["start"] = new List<object> { 0.0, 0.0 }, ["end"] = new List<object> { 400.0, 0.0 } },
                    new Dictionary<string, object> { ["type"] = "arc", ["start"] = new List<object> { 400.0, 0.0 }, ["end"] = new List<object> { 400.0, 200.0 }, ["turn_deg"] = 180.0 },
                    new Dictionary<string, object> { ["type"] = "line", ["start"] = new List<object> { 400.0, 200.0 }, ["end"] = new List<object> { 0.0, 200.0 } },
                    new Dictionary<string, object> { ["type"] = "line", ["start"] = new List<object> { 0.0, 200.0 }, ["end"] = new List<object> { 0.0, 0.0 } }
                },
                ["top_curves"] = new List<object>
                {
                    new Dictionary<string, object> { ["type"] = "line", ["start"] = new List<object> { 50.0, 20.0 }, ["end"] = new List<object> { 350.0, 20.0 } },
                    new Dictionary<string, object> { ["type"] = "arc", ["start"] = new List<object> { 350.0, 20.0 }, ["end"] = new List<object> { 350.0, 180.0 }, ["turn_deg"] = 180.0 },
                    new Dictionary<string, object> { ["type"] = "line", ["start"] = new List<object> { 350.0, 180.0 }, ["end"] = new List<object> { 50.0, 180.0 } },
                    new Dictionary<string, object> { ["type"] = "line", ["start"] = new List<object> { 50.0, 180.0 }, ["end"] = new List<object> { 50.0, 20.0 } }
                }
            };
            Assert.True(ParametricFormulaEngine.TryEvaluateBlend(blendArcFd, vars, out var ebArc, out string err1), err1);
            Assert.Equal("xy", ebArc.Plane);
            Assert.Equal(100.0, ebArc.BottomMm, 4);
            Assert.Equal(1100.0, ebArc.TopMm, 4);
            Assert.Equal(4, ebArc.BottomCurves.Count);
            Assert.Equal(4, ebArc.TopCurves.Count);
            var arcSeg = ebArc.BottomCurves.Find(c => c.Kind == "arc");
            Assert.NotNull(arcSeg);
            Assert.Equal(500.0, arcSeg.MidU, 3);
            Assert.Equal(100.0, arcSeg.MidV, 3);

            // Top profile plane elevation must strictly differ from bottom plane (prevents Revit 2024 code 1)
            var specXy = ParametricFormulaEngine.ComputeBlendPlaneSpecFt("xy", ebArc.BottomMm, ebArc.TopMm, 0.0);
            Assert.True(specXy.SeparationFt > 3.0);
            Assert.Equal(100.0 / 304.8, specXy.OriginZFt, 6);
            Assert.Equal(1100.0, specXy.TopWMm, 4);

            // 2. Full circle bottom -> full 360° elliptical_arc top: each auto-split into 2 bound segments (Revit NewBlend requirement)
            var blendEllipseFd = new Dictionary<string, object>
            {
                ["id"] = "form_blend_ell",
                ["kind"] = "blend",
                ["plane"] = "xz",
                ["from"] = 500.0,
                ["to"] = 0.0, // inverted from > to: must swap loops cleanly so BottomMm < TopMm
                ["bottom_curves"] = new List<object>
                {
                    new Dictionary<string, object> { ["type"] = "circle", ["center"] = new List<object> { 0.0, 0.0 }, ["radius"] = 200.0 }
                },
                ["top_curves"] = new List<object>
                {
                    new Dictionary<string, object> { ["type"] = "elliptical_arc", ["center"] = new List<object> { 0.0, 0.0 }, ["rx"] = 150.0, ["ry"] = 80.0, ["start_deg"] = 0.0, ["end_deg"] = 360.0 }
                }
            };
            Assert.True(ParametricFormulaEngine.TryEvaluateBlend(blendEllipseFd, vars, out var ebEll, out string err2), err2);
            Assert.Equal(0.0, ebEll.BottomMm, 4);
            Assert.Equal(500.0, ebEll.TopMm, 4);
            Assert.Equal(2, ebEll.BottomCurves.Count);
            Assert.Equal(2, ebEll.TopCurves.Count);
            Assert.All(ebEll.BottomCurves, c => Assert.Equal("elliptical_arc", c.Kind));
            Assert.All(ebEll.TopCurves, c => Assert.Equal("arc", c.Kind));
            var specXz = ParametricFormulaEngine.ComputeBlendPlaneSpecFt("xz", ebEll.BottomMm, ebEll.TopMm, 0.0);
            Assert.Equal(500.0 / 304.8, specXz.SeparationFt, 6);

            // 3. Unequal segment counts (4-edge bottom -> 3-edge top)
            var blendUnequalFd = new Dictionary<string, object>
            {
                ["id"] = "form_blend_unequal",
                ["kind"] = "blend",
                ["plane"] = "xy",
                ["from"] = 0.0,
                ["to"] = 600.0,
                ["bottom_profile"] = new List<object>
                {
                    new List<object> { 0.0, 0.0 },
                    new List<object> { 300.0, 0.0 },
                    new List<object> { 300.0, 300.0 },
                    new List<object> { 0.0, 300.0 }
                },
                ["top_profile"] = new List<object>
                {
                    new List<object> { 50.0, 50.0 },
                    new List<object> { 250.0, 50.0 },
                    new List<object> { 150.0, 250.0 }
                }
            };
            Assert.True(ParametricFormulaEngine.TryEvaluateBlend(blendUnequalFd, vars, out var ebUneq, out string err3), err3);
            Assert.Equal(4, ebUneq.BottomCurves.Count);
            Assert.Equal(3, ebUneq.TopCurves.Count);

            // 4. Coincident from == to must fail with explicit error reason (never send flat blend to Revit 2024)
            var flatBlendFd = new Dictionary<string, object>(blendUnequalFd) { ["to"] = 0.0 };
            Assert.False(ParametricFormulaEngine.TryEvaluateBlend(flatBlendFd, vars, out _, out string flatErr));
            Assert.Contains("coincide", flatErr);

            // 5. ComputeExpectedFormSpanMm includes blend forms
            BimBuilder.ComputeExpectedFormSpanMm(new List<Dictionary<string, object>> { blendArcFd }, vars, out double? spanX, out double? spanZ);
            Assert.NotNull(spanX);
            Assert.NotNull(spanZ);
            Assert.Equal(500.0, spanX.Value, 1);
            Assert.Equal(1000.0, spanZ.Value, 1);
        }

        [Fact]
        public void LinkedOrOpenedDocumentDoesNotReplaceTheActiveOne()
        {
            var open = new List<string> { "Link B", "Model A" };
            Assert.Equal("Model A", InstanceRegistry.ResolveActiveDocument(null, "Model A", "Link B", open));
            Assert.Equal("Link B", InstanceRegistry.ResolveActiveDocument("Link B", "Model A", null, open));
            // Saved under a new name: the old title is gone, the saved document takes its place.
            Assert.Equal("Model A2", InstanceRegistry.ResolveActiveDocument(null, "Model A", "Model A2", new List<string> { "X", "Model A2" }));
            Assert.Null(InstanceRegistry.ResolveActiveDocument(null, "Model A", null, new List<string>()));
        }

        [Fact]
        public void NamedLevelIsAdoptedUnlessTrackedElsewhere()
        {
            Assert.Equal("create", BimBuilder.ClassifyNamedLevelAdoption(false, false));
            Assert.Equal("adopt", BimBuilder.ClassifyNamedLevelAdoption(true, false));
            Assert.Equal("conflict", BimBuilder.ClassifyNamedLevelAdoption(true, true));
        }

        [Fact]
        public void VoidAcrossMaterialsIsSplitIntoOneCopyPerMaterial()
        {
            var mats = new Dictionary<string, string> { ["stone1"] = "Stone", ["ring"] = "Green", ["stone2"] = "stone" };
            var groups = BimBuilder.GroupVoidTargetsByMaterial(new[] { "stone1", "ring", "stone2" }, mats);
            Assert.Equal(2, groups.Count);
            Assert.Equal(new[] { "stone1", "stone2" }, groups[0]);
            Assert.Equal(new[] { "ring" }, groups[1]);

            var copies = BimBuilder.SplitVoidForRemainingMaterials(
                new Dictionary<string, object> { ["id"] = "cut", ["is_void"] = true },
                new List<List<string>> { groups[1] });
            var copy = Assert.Single(copies);
            Assert.Equal("cut", copy["id"]);
            Assert.Equal(new object[] { "ring" }, (List<object>)copy["cuts_form_ids"]);
            Assert.True(copy.ContainsKey(BimBuilder.VoidMaterialCopyKey));

            Dictionary<string, object> Def(string ringMaterial) => new Dictionary<string, object>
            {
                ["key"] = "k",
                ["parametric"] = new Dictionary<string, object>
                {
                    ["forms"] = new List<object>
                    {
                        new Dictionary<string, object> { ["id"] = "body", ["material"] = "Stone" },
                        new Dictionary<string, object> { ["id"] = "ring", ["material"] = ringMaterial },
                        new Dictionary<string, object> { ["id"] = "cut", ["is_void"] = true }
                    }
                }
            };
            Assert.True(BimBuilder.HasVoidAcrossMaterials(Def("Green")));
            Assert.False(BimBuilder.HasVoidAcrossMaterials(Def("Stone")));
        }

        [Fact]
        public void ApplyBatchStopsOnlyAfterSomeWorkAndReturnsResumeToken()
        {
            Assert.False(ApplyBatch.IsBudgetSpent(0, 1000000, 5));
            Assert.False(ApplyBatch.IsBudgetSpent(1000, 5000, 0));
            Assert.False(ApplyBatch.IsBudgetSpent(1000, 500, 3));
            Assert.True(ApplyBatch.IsBudgetSpent(1000, 1000, 1));

            var batch = ApplyBatch.FromParams(new Dictionary<string, object>
            {
                ["batch_budget_ms"] = 1000,
                ["resume"] = new Dictionary<string, object>
                {
                    ["next_index"] = 7,
                    ["mep_mutated"] = true,
                    ["failed_families"] = new List<object> { "fam/a" }
                }
            });
            Assert.True(batch.Resumed);
            Assert.True(batch.Complete);
            Assert.Equal(7, batch.NextIndex);
            Assert.True(batch.MepMutated);
            Assert.Contains("fam/a", batch.FailedFamilies);

            batch.AdvanceTo(9);
            batch.StopAt("elements");
            var res = batch.ToResult(20);
            Assert.Equal(false, res["complete"]);
            Assert.Equal(9, res["elements_done"]);
            Assert.Equal(9, ((Dictionary<string, object>)res["resume"])["next_index"]);

            var whole = ApplyBatch.FromParams(new Dictionary<string, object>());
            Assert.False(whole.Resumed);
            Assert.False(whole.Enabled);
            Assert.False(whole.ToResult(20).ContainsKey("resume"));
        }

        [Fact]
        public void Prune_NeverDeletesLoadedFamilies()
        {
            var seen = new HashSet<string> { "wall/kept" };
            Assert.True(SyncEngine.IsPrunable("wall/gone", "src", "src", seen));
            Assert.False(SyncEngine.IsPrunable("wall/kept", "src", "src", seen));
            Assert.False(SyncEngine.IsPrunable("wall/gone", "other", "src", seen));
            Assert.False(SyncEngine.IsPrunable("family_def:src/door", "src", "src", seen));
        }

        [Fact]
        public void Arc143_PruneWithOnlyPatterns_DeletesOnlyMatchingKeys()
        {
            var seen = new HashSet<string> { "door/D1", "wall/W1" };
            var only = new List<string> { "door/*", "win/W?" };

            // Orphaned door matching mask -> prunable
            Assert.True(SyncEngine.IsPrunable("door/D2", "src", "src", seen, only));
            Assert.True(SyncEngine.IsPrunable("win/W9", "src", "src", seen, only));
            // Seen door -> not prunable
            Assert.False(SyncEngine.IsPrunable("door/D1", "src", "src", seen, only));
            // Orphaned wall NOT matching mask -> NEVER prunable
            Assert.False(SyncEngine.IsPrunable("wall/W2", "src", "src", seen, only));
            Assert.False(SyncEngine.IsPrunable("win/W10", "src", "src", seen, only));
            // Different source -> never prunable
            Assert.False(SyncEngine.IsPrunable("door/D3", "other", "src", seen, only));
        }

        [Fact]
        public void Arc138_LevelRekeyAdoption_AllowsSameSourceSameElevation_BlocksOtherSourceOrDifferentElevation()
        {
            // Same source + same elevation (within 1 mm) -> adopt & re-key
            Assert.Equal("adopt", BimBuilder.ClassifyNamedLevelAdoption(
                hasNamedLevel: true,
                namedLevelTracked: true,
                trackedSourceId: "bimcraft:building",
                currentSourceId: "bimcraft:building",
                elevationDiffMm: 0.4));

            // Untracked level -> still adopt regardless of elevation
            Assert.Equal("adopt", BimBuilder.ClassifyNamedLevelAdoption(
                hasNamedLevel: true,
                namedLevelTracked: false,
                trackedSourceId: null,
                currentSourceId: "bimcraft:building",
                elevationDiffMm: 500.0));

            // Different source.id -> LEVEL_NAME_CONFLICT stays
            Assert.Equal("conflict", BimBuilder.ClassifyNamedLevelAdoption(
                hasNamedLevel: true,
                namedLevelTracked: true,
                trackedSourceId: "other_source",
                currentSourceId: "bimcraft:building",
                elevationDiffMm: 0.0));

            // Same source.id but different elevation (> 1 mm) -> LEVEL_NAME_CONFLICT stays
            Assert.Equal("conflict", BimBuilder.ClassifyNamedLevelAdoption(
                hasNamedLevel: true,
                namedLevelTracked: true,
                trackedSourceId: "bimcraft:building",
                currentSourceId: "bimcraft:building",
                elevationDiffMm: 150.0));

            // Missing level -> create
            Assert.Equal("create", BimBuilder.ClassifyNamedLevelAdoption(
                hasNamedLevel: false,
                namedLevelTracked: false,
                trackedSourceId: null,
                currentSourceId: "bimcraft:building",
                elevationDiffMm: 0.0));
        }

        [Fact]
        public void Arc138_PruneNeverDeletesAdoptedOrRekeyedElements_IncludingAcrossBatchedResume()
        {
            // Old key "bimcraft/grid/old-guid" (ElementId 501) was adopted under "bimcraft/grid/a" in the same run.
            // Old key "bimcraft/level/old-guid" (ElementId 311) was re-keyed under "bimcraft/level/l1".
            // Genuine orphan "bimcraft/wall/deleted" (ElementId 777) was NOT adopted or updated.
            var seenKeys = new HashSet<string> { "bimcraft/grid/a", "bimcraft/level/l1" };
            var protectedIds = new HashSet<long> { 501L, 311L };

            Assert.False(SyncEngine.IsPrunable("bimcraft/grid/old-guid", "src", "src", seenKeys, null, 501L, protectedIds));
            Assert.False(SyncEngine.IsPrunable("bimcraft/level/old-guid", "src", "src", seenKeys, null, 311L, protectedIds));
            Assert.True(SyncEngine.IsPrunable("bimcraft/wall/deleted", "src", "src", seenKeys, null, 777L, protectedIds));

            // Verify ApplyBatch persists protected_element_ids across resume tokens
            var batch1 = new ApplyBatch(1000, null);
            batch1.ProtectElementId(501L);
            batch1.ProtectElementId(311L);
            batch1.AdvanceTo(2);
            batch1.StopAt("elements");
            var part1Res = batch1.ToResult(5);
            var resumeToken = (Dictionary<string, object>)part1Res["resume"];

            var batch2 = new ApplyBatch(1000, resumeToken);
            Assert.Contains(501L, batch2.ProtectedElementIds);
            Assert.Contains(311L, batch2.ProtectedElementIds);
            Assert.False(SyncEngine.IsPrunable("bimcraft/grid/old-guid", "src", "src", seenKeys, null, 501L, batch2.ProtectedElementIds));
        }

        [Fact]
        public void Arc146_BasePointShiftWarning_SilentAtZeroShift_WarnsAndNamesOriginWhenShifted()
        {
            // Zero shift -> null (no extra messages!)
            var zeroBp = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["x_mm"] = 0.0,
                ["y_mm"] = 0.0,
                ["z_mm"] = 0.0,
                ["angle_deg"] = 0.0
            };
            Assert.Null(SyncEngine.BuildBasePointShiftWarning(zeroBp, "internal"));
            Assert.Null(SyncEngine.BuildBasePointShiftWarning(zeroBp, "project_base"));

            // Non-zero Z shift -> emits PROJECT_BASE_POINT_SHIFTED naming input IR origin
            var shiftedZ = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["x_mm"] = 0.0,
                ["y_mm"] = 0.0,
                ["z_mm"] = 500.0,
                ["angle_deg"] = 0.0
            };
            var warnInternal = SyncEngine.BuildBasePointShiftWarning(shiftedZ, "internal");
            Assert.NotNull(warnInternal);
            Assert.Equal("PROJECT_BASE_POINT_SHIFTED", warnInternal["code"]);
            Assert.Equal("internal", warnInternal["origin"]);
            Assert.Contains("origin='internal'", Convert.ToString(warnInternal["message"]));
            Assert.Contains("500.0", Convert.ToString(warnInternal["message"]));

            // Non-zero rotation only -> also emits warning naming project_base
            var rotatedOnly = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["x_mm"] = 0.0,
                ["y_mm"] = 0.0,
                ["z_mm"] = 0.0,
                ["angle_deg"] = 12.5
            };
            var warnRot = SyncEngine.BuildBasePointShiftWarning(rotatedOnly, "project_base");
            Assert.NotNull(warnRot);
            Assert.Equal("project_base", warnRot["origin"]);
            Assert.Contains("12.50 deg", Convert.ToString(warnRot["message"]));
        }

        [Fact]
        public void Arc146_ConstantLevelElevationShift_WarnsOnConstantDelta_SilentOnZeroOrMixedDeltas()
        {
            var revitLevels = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase)
            {
                ["L1"] = 500.0,
                ["L2"] = 3500.0,
                ["L3"] = 6500.0
            };

            // Zero shift -> null (no extra messages!)
            var irMatching = new List<(string, double)> { ("L1", 500.0), ("L2", 3500.0), ("L3", 6500.0) };
            Assert.Null(SyncEngine.DetectConstantLevelElevationShiftWarning(irMatching, revitLevels, "internal", 500.0));

            // Constant -500 mm shift across all 3 levels -> warns!
            var irShifted = new List<(string, double)> { ("L1", 0.0), ("L2", 3000.0), ("L3", 6000.0) };
            var warn = SyncEngine.DetectConstantLevelElevationShiftWarning(irShifted, revitLevels, "internal", 500.0);
            Assert.NotNull(warn);
            Assert.Equal("LEVEL_ELEVATION_CONSTANT_SHIFT", warn["code"]);
            Assert.Equal(-500.0, Convert.ToDouble(warn["shift_mm"]));
            Assert.Contains("-500.0 mm", Convert.ToString(warn["message"]));

            // Non-constant deltas (intentional floor height change) -> null!
            var irMixed = new List<(string, double)> { ("L1", 500.0), ("L2", 3800.0), ("L3", 7200.0) };
            Assert.Null(SyncEngine.DetectConstantLevelElevationShiftWarning(irMixed, revitLevels, "project_base", 0.0));

            // Single level matching PBP Z shift -> warns; single level with unrelated delta -> null
            var irSinglePbp = new List<(string, double)> { ("L1", 0.0) };
            Assert.NotNull(SyncEngine.DetectConstantLevelElevationShiftWarning(irSinglePbp, revitLevels, "internal", 500.0));
            var irSingleOther = new List<(string, double)> { ("L1", 250.0) };
            Assert.Null(SyncEngine.DetectConstantLevelElevationShiftWarning(irSingleOther, revitLevels, "internal", 500.0));
        }

        [Fact]
        public void CurtainLines_AreInnerPositions_AndMustFillTheWall()
        {
            Assert.Equal(new List<double> { 800, 1800 }, BimBuilder.CurtainLinePositionsMm(new List<double> { 800, 1000, 1200 }, 3000, "columns", "w"));
            Assert.Empty(BimBuilder.CurtainLinePositionsMm(new List<double>(), 3000, "columns", "w"));
            Assert.Equal("CURTAIN_GRID_MISMATCH", Assert.Throws<BimmuxException>(() =>
                BimBuilder.CurtainLinePositionsMm(new List<double> { 800, 1000 }, 3000, "columns", "w")).ErrorCode);
            Assert.Equal("CURTAIN_GRID_INVALID", Assert.Throws<BimmuxException>(() =>
                BimBuilder.CurtainLinePositionsMm(new List<double> { 3000, 0 }, 3000, "columns", "w")).ErrorCode);
        }

        [Fact]
        public void CurtainLines_AreMovedRatherThanReplaced()
        {
            Assert.Equal(new[] { 0, 1 }, BimBuilder.MatchCurtainLines(new List<double> { 800, 1800 }, new List<double> { 700, 1900 }));
            // A line is added: the two old ones stay with their nearest new places.
            Assert.Equal(new[] { 0, 1 }, BimBuilder.MatchCurtainLines(new List<double> { 800, 1800 }, new List<double> { 800, 1800, 2300 }));
            // A line goes: the middle one has no place left.
            Assert.Equal(new[] { 0, -1, 1 }, BimBuilder.MatchCurtainLines(new List<double> { 800, 1800, 2300 }, new List<double> { 800, 2300 }));
        }

        [Fact]
        public void CurtainCells_AreFoundByPosition()
        {
            var lines = new List<double> { 8, 18 };
            Assert.Equal(0, BimBuilder.CurtainCellAt(lines, 30, 4, 1e-4));
            Assert.Equal(1, BimBuilder.CurtainCellAt(lines, 30, 13, 1e-4));
            Assert.Equal(2, BimBuilder.CurtainCellAt(lines, 30, 29, 1e-4));
            Assert.Equal(-1, BimBuilder.CurtainCellAt(lines, 30, 31, 1e-4));
            Assert.Equal(-1, BimBuilder.CurtainCellAt(lines, 30, -1, 1e-4));

            Assert.True(BimBuilder.TryReadCell(new Dictionary<string, object> { ["column"] = 2L, ["row"] = 0L }, out int c, out int r));
            Assert.Equal((2, 0), (c, r));
            Assert.False(BimBuilder.TryReadCell(new Dictionary<string, object> { ["column"] = -1L, ["row"] = 0L }, out _, out _));
        }

        [Fact]
        public void OrdinaryWallsAndFamilies_AreNotTakenForCurtainOnes()
        {
            var plain = new Dictionary<string, object> { ["kind"] = "wall", ["type_name"] = "Generic" };
            Assert.False(BimBuilder.HasCurtainSpec(plain));
            Assert.Null(JsonCodec.FindObject(plain, "cell"));
            plain["curtain"] = new Dictionary<string, object> { ["columns"] = new List<object> { 1000.0 } };
            Assert.True(BimBuilder.HasCurtainSpec(plain));
        }

        [Fact]
        public void MullionAndPanelTypes_ComeBeforeWallTypes()
        {
            int Order(string kind) => BimBuilder.SystemTypeOrder(new Dictionary<string, object> { ["kind"] = kind });
            Assert.True(Order("mullion") < Order("wall"));
            Assert.True(Order("curtain_panel") < Order("wall"));
        }

        [Fact]
        public void Arc152_AreaSchemeResolutionAndSelection()
        {
            var direct = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["area_scheme"] = "Gross Building"
            };
            Assert.Equal("Gross Building", BimBuilder.ResolveRequestedAreaScheme(direct));

            var fromParam = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["parameters"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["AreaScheme"] = "Rentable"
                }
            };
            Assert.Equal("Rentable", BimBuilder.ResolveRequestedAreaScheme(fromParam));
            Assert.Equal(string.Empty, BimBuilder.ResolveRequestedAreaScheme(new Dictionary<string, object>()));

            var schemes = new List<string> { "Gross Building", "Rentable", "Net Floor" };
            Assert.Equal(0, BimBuilder.SelectAreaPlanIndex(schemes, string.Empty));
            Assert.Equal(1, BimBuilder.SelectAreaPlanIndex(schemes, "Rentable"));
            Assert.Equal(2, BimBuilder.SelectAreaPlanIndex(schemes, "net floor"));
            Assert.Equal(-1, BimBuilder.SelectAreaPlanIndex(schemes, "Missing Scheme"));
            Assert.Equal(-1, BimBuilder.SelectAreaPlanIndex(new List<string>(), "Rentable"));
        }

        [Fact]
        public void Arc156_AreaBoundaryOwnerTagAndLoopCollection()
        {
            Assert.Equal("bimmux:area_boundary:zones/bldg/l1/gross", BimBuilder.AreaBoundaryOwnerTag("zones/bldg/l1/gross"));
            Assert.True(BimBuilder.IsOwnedAreaBoundaryComment("bimmux:area_boundary:zones/bldg/l1/gross", "zones/bldg/l1/gross"));
            Assert.False(BimBuilder.IsOwnedAreaBoundaryComment("bimmux:area_boundary:zones/bldg/l1/net", "zones/bldg/l1/gross"));
            Assert.False(BimBuilder.IsOwnedAreaBoundaryComment("manual user line", "zones/bldg/l1/gross"));

            var dummySeg = new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line" };
            var el = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["boundary"] = new List<object> { dummySeg, dummySeg, dummySeg, dummySeg },
                ["openings"] = new List<object>
                {
                    new List<object> { dummySeg, dummySeg, dummySeg, dummySeg },
                    new List<object> { dummySeg, dummySeg } // malformed < 3 segments -> skipped
                }
            };
            var loops = BimBuilder.CollectAreaBoundaryLoops(el);
            Assert.Equal(2, loops.Count);
            Assert.Equal(4, loops[0].Count);
            Assert.Equal(4, loops[1].Count);

            Assert.Empty(BimBuilder.CollectAreaBoundaryLoops(new Dictionary<string, object>()));
        }

        [Fact]
        public void StairsRampsRailings_KindOrderAndTopologicalSort()
        {
            Assert.Equal(48, SyncEngine.GetKindOrder("stair"));
            Assert.Equal(48, SyncEngine.GetKindOrder("ramp"));
            Assert.Equal(55, SyncEngine.GetKindOrder("railing"));
            Assert.True(SyncEngine.GetKindOrder("beam") < SyncEngine.GetKindOrder("stair"));
            Assert.True(SyncEngine.GetKindOrder("stair") < SyncEngine.GetKindOrder("railing"));
            Assert.True(SyncEngine.GetKindOrder("ramp") < SyncEngine.GetKindOrder("railing"));

            var input = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object> { ["sync_key"] = "rail/left", ["kind"] = "railing", ["host_sync_key"] = "stair/main" },
                new Dictionary<string, object> { ["sync_key"] = "stair/main", ["kind"] = "stair" },
                new Dictionary<string, object> { ["sync_key"] = "ramp/entry", ["kind"] = "ramp" },
                new Dictionary<string, object> { ["sync_key"] = "floor/l1", ["kind"] = "floor" }
            };

            var sorted = SyncEngine.SortElementsTopologically(input);
            Assert.Equal("floor/l1", sorted[0]["sync_key"]);
            Assert.Equal("stair/main", sorted[1]["sync_key"]);
            Assert.Equal("ramp/entry", sorted[2]["sync_key"]);
            Assert.Equal("rail/left", sorted[3]["sync_key"]);

            // ExpandPullCategories includes Stairs, Ramps, Railings by default and maps OST_* tokens
            var defaults = SyncEngine.ExpandPullCategories(null);
            Assert.Contains("Stairs", defaults);
            Assert.Contains("Ramps", defaults);
            Assert.Contains("Railings", defaults);

            var mapped = SyncEngine.ExpandPullCategories(new[] { "OST_Stairs", "OST_Ramps", "OST_StairsRailing" });
            Assert.Contains("Stairs", mapped);
            Assert.Contains("Ramps", mapped);
            Assert.Contains("Railings", mapped);
        }

        [Fact]
        public void StairRunAndRiserCalculation_HandlesExplicitAndShorthandGeometry()
        {
            // 1. Desired risers: 3000 mm height at default 180 mm max riser -> ceil(3000 / 180) = 17
            double h3000Ft = 3000.0 / 304.8;
            Assert.Equal(17, BimBuilder.ComputeDesiredRisers(h3000Ft, null));
            Assert.Equal(18, BimBuilder.ComputeDesiredRisers(h3000Ft, 18));
            Assert.Equal(2, BimBuilder.ComputeDesiredRisers(0.1, 1)); // clamped >= 2

            // 2. Top offset relative to upper level when explicit height differs from level delta
            var (topOffFt, effHeightFt) = BimBuilder.ComputeStairTopOffsetFt(
                baseLevelElevFt: 0.0,
                baseOffsetFt: 100.0 / 304.8,
                topLevelElevFt: 3000.0 / 304.8,
                explicitTopOffsetFt: null,
                explicitHeightFt: 2800.0 / 304.8);
            Assert.Equal(-100.0 / 304.8, topOffFt, 6);
            Assert.Equal(2800.0 / 304.8, effHeightFt, 6);

            // 3. Explicit start + end run geometry (always flattened horizontally to runBaseElevFt)
            double treadFt = 280.0 / 304.8;
            double widthFt = 1200.0 / 304.8;
            var explicitRun = BimBuilder.ComputeStairRunGeometry(
                startFt: (0.0, 0.0, 0.0),
                endFt: (10.0, 0.0, 5.0),
                angleDeg: null,
                lengthFt: null,
                widthFt: widthFt,
                defaultWidthFt: widthFt,
                treadDepthFt: treadFt,
                riserCount: 10,
                runBaseElevFt: 1.5);
            Assert.Equal(0.0, explicitRun.StartFt.X, 6);
            Assert.Equal(10.0, explicitRun.EndFt.X, 6);
            Assert.Equal(1.5, explicitRun.StartFt.Z, 6);
            Assert.Equal(1.5, explicitRun.EndFt.Z, 6);
            Assert.Equal(10.0, explicitRun.RunLengthFt, 6);
            Assert.Equal(1.0, explicitRun.DirX, 6);
            Assert.Equal(0.0, explicitRun.DirY, 6);

            // 4. Shorthand start + angle_deg (90 deg -> +Y) with omitted length -> (risers - 1) * treadDepth
            var shorthandRun = BimBuilder.ComputeStairRunGeometry(
                startFt: (2.0, 3.0, 0.0),
                endFt: null,
                angleDeg: 90.0,
                lengthFt: null,
                widthFt: null,
                defaultWidthFt: widthFt,
                treadDepthFt: treadFt,
                riserCount: 11,
                runBaseElevFt: 0.0);
            Assert.Equal(10.0 * treadFt, shorthandRun.RunLengthFt, 6);
            Assert.Equal(2.0, shorthandRun.EndFt.X, 6);
            Assert.Equal(3.0 + 10.0 * treadFt, shorthandRun.EndFt.Y, 6);
            Assert.Equal(widthFt, shorthandRun.WidthFt, 6);

            // 5. Relative vs absolute landing elevation resolution
            Assert.Equal(5.0, BimBuilder.ComputeRelativeStairElevationFt(5.0, 10.0, 10.0), 6);
            Assert.Equal(5.0, BimBuilder.ComputeRelativeStairElevationFt(15.0, 10.0, 10.0), 6);
            // An absolute elevation that rounding puts just below the base is still absolute, not base + base
            Assert.Equal(0.0, BimBuilder.ComputeRelativeStairElevationFt(55.1181102362, 55.1181102363, 5.9), 6);
        }

        [Fact]
        public void StairFlightProfile_LeavesTheLastRiserToTheFloorAbove()
        {
            // 11 risers @ 150 mm, 10 treads @ 300 mm, waist 180 mm: the same body as in bimmux-geom
            var p = BimBuilder.ComputeStairFlightProfileFt(3000.0, 11, 150.0, 180.0);
            Assert.Equal(1500.0, p.Max(q => q.Z), 6);
            Assert.Equal(3000.0, p.Max(q => q.S), 6);
            double area = 0.0;
            for (int i = 0; i < p.Count; i++)
            {
                var (a, c) = (p[i], p[(i + 1) % p.Count]);
                area += (a.S * c.Z - c.S * a.Z) / 2.0;
            }
            double down = 180.0 * Math.Sqrt(1.25);
            double expected = 300.0 * 150.0 * 55.0 - 0.5 * (3000.0 - down / 0.5) * (1500.0 - down);
            Assert.Equal(expected, Math.Abs(area), 3);
        }

        [Fact]
        public void FirstPointZ_ReadsPointsAndCurves()
        {
            var pt = new List<object> { 1.0, 2.0, 1650.0 };
            Assert.Equal(1650.0, BimBuilder.FirstPointZ(pt));
            Assert.Equal(1650.0, BimBuilder.FirstPointZ(new List<object> { pt, pt }));
            Assert.Equal(1650.0, BimBuilder.FirstPointZ(new List<object> { new Dictionary<string, object> { ["start"] = pt } }));
            Assert.Null(BimBuilder.FirstPointZ(new List<object> { 1.0, 2.0 }));
            Assert.Null(BimBuilder.FirstPointZ(null));
        }

        [Fact]
        public void OwnTypeNames_KeepTheRequestedNameAndAddTheSizeOnlyOnConflict()
        {
            Assert.Equal("Pylon 250x900", BimBuilder.OwnTypeName(" Pylon 250x900 ", "x"));
            Assert.Equal("A_B", BimBuilder.OwnTypeName("A:B", "x"));
            Assert.Equal("250x900", BimBuilder.OwnTypeName(null, "250x900"));
            Assert.Equal("250.5", BimBuilder.FormatSizeMm(250.5));

            var sizes = new Dictionary<string, string> { ["Pylon"] = "250x900" };
            string Pick(string size) => BimBuilder.PickOwnTypeName(
                "Pylon", size, sizes.ContainsKey, n => sizes[n] == size);
            Assert.Equal("Pylon", Pick("250x900"));
            Assert.Equal("Pylon (300x900)", Pick("300x900"));
            sizes["Pylon (300x900)"] = "other";
            Assert.Equal("Pylon (300x900) 2", Pick("300x900"));
        }

        [Fact]
        public void RoundColumn_NeverSharesTheFamilyOfRectangularColumns()
        {
            Dictionary<string, object> Column(object round, string family = null) => new Dictionary<string, object>
            {
                ["family_name"] = family,
                ["extensions"] = new Dictionary<string, object> { ["bimcraft_round"] = round }
            };
            Assert.True(BimBuilder.IsRoundColumn(Column(true)));
            Assert.True(BimBuilder.IsRoundColumn(Column(false, BimBuilder.OwnRoundColumnFamily)));
            Assert.False(BimBuilder.IsRoundColumn(Column(false, BimBuilder.OwnColumnFamily)));
            Assert.False(BimBuilder.IsRoundColumn(new Dictionary<string, object>()));

            var names = new HashSet<string>();
            foreach (bool structural in new[] { true, false })
                foreach (bool round in new[] { true, false })
                {
                    string name = BimBuilder.OwnColumnFamilyName(structural, round);
                    Assert.True(names.Add(name));
                    Assert.True(BimBuilder.IsOwnColumnFamily(name));
                }
            Assert.False(BimBuilder.IsOwnColumnFamily("Concrete-Round-Column"));
        }

        [Fact]
        public void RampBoundaryAndSlopeCalculation_UsesTangentRiseOverRunAndSelectsRepresentation()
        {
            // 1. Centerline straight ramp (10 ft run, 5 ft rise -> tan = 0.5, NOT radians 0.4636!)
            //    This verifies Revit Floor.Create slope convention ("Slope is Slope, Not Radians").
            var steepSpec = BimBuilder.ComputeRampBoundaryAndSlope(
                curveStartFt: (0.0, 0.0, 0.0),
                curveEndFt: (10.0, 0.0, 0.0),
                widthFt: 4.0,
                baseLevelElevFt: 0.0,
                baseOffsetFt: 0.0,
                topLevelElevFt: null,
                explicitHeightFt: 5.0,
                explicitSlopeTan: null);

            Assert.Equal(4, steepSpec.BoundaryEdgesFt.Count);
            Assert.Equal(10.0, steepSpec.RunLengthFt, 6);
            Assert.Equal(5.0, steepSpec.RiseFt, 6);
            Assert.Equal(0.5, steepSpec.SlopeTan, 6);
            Assert.Equal(Math.Atan2(5.0, 10.0), steepSpec.SlopeAngleRad, 6);
            Assert.NotEqual(steepSpec.SlopeAngleRad, steepSpec.SlopeTan);

            // Tail lies on lower boundary edge p3(0, +2) -> p0(0, -2) at midpoint (0, 0)
            Assert.Equal((0.0, 0.0), steepSpec.SlopeArrowTailFt);
            Assert.Equal((10.0, 0.0), steepSpec.SlopeArrowHeadFt);
            // Verify rectangle corners span Y in [-2, +2] and X in [0, 10]
            Assert.Equal((0.0, -2.0), steepSpec.BoundaryEdgesFt[0].Start);
            Assert.Equal((10.0, -2.0), steepSpec.BoundaryEdgesFt[0].End);
            Assert.Equal((10.0, 2.0), steepSpec.BoundaryEdgesFt[1].End);
            Assert.Equal((0.0, 2.0), steepSpec.BoundaryEdgesFt[2].End);

            // 2. Explicit 1:12 ADA slope ratio without height -> rise = run / 12
            var adaSpec = BimBuilder.ComputeRampBoundaryAndSlope(
                curveStartFt: (0.0, 0.0, 0.0),
                curveEndFt: (0.0, 24.0, 0.0),
                widthFt: 5.0,
                baseLevelElevFt: 0.0,
                baseOffsetFt: 0.0,
                topLevelElevFt: null,
                explicitHeightFt: null,
                explicitSlopeTan: 1.0 / 12.0);
            Assert.Equal(24.0, adaSpec.RunLengthFt, 6);
            Assert.Equal(2.0, adaSpec.RiseFt, 6);
            Assert.Equal(1.0 / 12.0, adaSpec.SlopeTan, 6);

            // 3. Representation auto-selection
            Assert.Equal("sloped_floor", BimBuilder.SelectRampRepresentation(new Dictionary<string, object>
            {
                ["curve"] = new Dictionary<string, object> { ["type"] = "line" }
            }));
            Assert.Equal("direct_shape", BimBuilder.SelectRampRepresentation(new Dictionary<string, object>
            {
                ["representation"] = "direct_shape"
            }));
            Assert.Equal("direct_shape", BimBuilder.SelectRampRepresentation(new Dictionary<string, object>
            {
                ["curve"] = new Dictionary<string, object> { ["type"] = "arc" }
            }));
            Assert.Equal("direct_shape", BimBuilder.SelectRampRepresentation(new Dictionary<string, object>
            {
                ["runs"] = new List<object> { new Dictionary<string, object>(), new Dictionary<string, object>() }
            }));
            Assert.Equal("direct_shape", BimBuilder.SelectRampRepresentation(new Dictionary<string, object>
            {
                ["landings"] = new List<object> { new Dictionary<string, object>() }
            }));
        }

        [Fact]
        public void RailingSideSelection_ClassifiesLeftRightAndStashesUnclaimedSibling()
        {
            // Stair climbing along +X from (0, 0): +Y is left, -Y is right
            var (leftLabel, leftCross) = BimBuilder.ClassifyRailingSide((0.0, 0.0), (1.0, 0.0), (5.0, 2.0));
            var (rightLabel, rightCross) = BimBuilder.ClassifyRailingSide((0.0, 0.0), (1.0, 0.0), (5.0, -2.0));
            Assert.Equal("left", leftLabel);
            Assert.True(leftCross > 0.0);
            Assert.Equal("right", rightLabel);
            Assert.True(rightCross < 0.0);

            // Stair climbing along +Y from (0, 0): -X is left, +X is right
            var (northLeft, _) = BimBuilder.ClassifyRailingSide((0.0, 0.0), (0.0, 1.0), (-2.0, 5.0));
            var (northRight, _) = BimBuilder.ClassifyRailingSide((0.0, 0.0), (0.0, 1.0), (2.0, 5.0));
            Assert.Equal("left", northLeft);
            Assert.Equal("right", northRight);

            var candidates = new List<(long Id, double Cross)>
            {
                (101L, leftCross),
                (102L, rightCross)
            };

            // Requesting "left" chooses 101 and stashes 102 as "right"
            var pickLeft = BimBuilder.SelectRailingForSide(candidates, "left");
            Assert.Equal(101L, pickLeft.ChosenId);
            var stashedRight = Assert.Single(pickLeft.RemainingToStash);
            Assert.Equal(102L, stashedRight.Id);
            Assert.Equal("right", stashedRight.Side);

            // Requesting "right" chooses 102 and stashes 101 as "left"
            var pickRight = BimBuilder.SelectRailingForSide(candidates, "right");
            Assert.Equal(102L, pickRight.ChosenId);
            var stashedLeft = Assert.Single(pickRight.RemainingToStash);
            Assert.Equal(101L, stashedLeft.Id);
            Assert.Equal("left", stashedLeft.Side);

            // Requesting "both" chooses primary and stashes NOTHING so both sides stay in the document
            var pickBoth = BimBuilder.SelectRailingForSide(candidates, "both");
            Assert.Equal(101L, pickBoth.ChosenId);
            Assert.Empty(pickBoth.RemainingToStash);
        }
    }
}
