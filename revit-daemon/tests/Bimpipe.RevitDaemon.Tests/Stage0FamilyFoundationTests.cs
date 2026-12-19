using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Xunit;

namespace Bimpipe.RevitDaemon.Tests
{
    /// <summary>
    /// Headless unit tests for ARC-64 (BIMCraft -> Revit Stage 0 foundation fixes):
    /// - Ghost noop prevention when a tracked element is invalidated mid-batch (IsValidObject == false)
    /// - Dependency-aware topological sorting (host_sync_key / parent_sync_key / depends_on + cycle safety)
    /// - Strict FamilySymbol resolution (never silently substituting a wrong family when fallbackTypes=false)
    /// - Metric-only EN/RU category &amp; hosting .rft template resolution (no imperial fallback)
    /// - GOST/ADSK family name sanitization
    /// - Shared Parameter GUID extraction and metric/angle unit conversion
    /// </summary>
    public class Stage0FamilyFoundationTests
    {
        [Fact]
        public void SyncEngine_ClassifyTrackedAction_InvalidatedElementNeverReturnsGhostNoop()
        {
            var door = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "door/D-101",
                ["kind"] = "family_instance",
                ["family_name"] = "ADSK_Дверь_Входная",
                ["type_name"] = "900x2100",
                ["host_sync_key"] = "wall/W-01",
                ["location"] = new List<object> { 1500.0, 0.0, 0.0 },
                ["parameters"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["Mark"] = "Д-01" }
            };

            var hashes = ElementTracker.ComputeHashes(door, includeAnnotationWriteParams: true);

            // Live element with identical geom+meta hash -> noop
            Assert.Equal("noop", SyncEngine.ClassifyTrackedAction(
                hasLiveElement: true,
                storedHashEncoded: hashes.Encoded,
                currentHashes: hashes,
                applyAnnotations: true,
                hasWriteParams: false,
                colorsRequested: false));

            // Cascade-deleted element (IsValidObject == false -> hasLiveElement == false) MUST upsert, NEVER noop
            Assert.Equal("upsert", SyncEngine.ClassifyTrackedAction(
                hasLiveElement: false,
                storedHashEncoded: hashes.Encoded,
                currentHashes: hashes,
                applyAnnotations: true,
                hasWriteParams: false,
                colorsRequested: false));

            // Live element with only meta change -> updated_params_only
            var doorRenamed = new Dictionary<string, object>(door, StringComparer.Ordinal)
            {
                ["parameters"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["Mark"] = "Д-02" }
            };
            var hashesRenamed = ElementTracker.ComputeHashes(doorRenamed, includeAnnotationWriteParams: true);
            Assert.Equal("updated_params_only", SyncEngine.ClassifyTrackedAction(
                hasLiveElement: true,
                storedHashEncoded: hashes.Encoded,
                currentHashes: hashesRenamed,
                applyAnnotations: true,
                hasWriteParams: false,
                colorsRequested: false));

            // Invalidated element with meta change MUST still upsert, not crash in params-only path
            Assert.Equal("upsert", SyncEngine.ClassifyTrackedAction(
                hasLiveElement: false,
                storedHashEncoded: hashes.Encoded,
                currentHashes: hashesRenamed,
                applyAnnotations: true,
                hasWriteParams: false,
                colorsRequested: false));
        }

        [Fact]
        public void SyncEngine_SortElementsTopologically_RespectsExplicitDependenciesAndHandlesCycles()
        {
            var elements = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "fam/parent_window",
                    ["kind"] = "component_family",
                    ["depends_on"] = new List<object> { "fam/child_sash" }
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "fam/child_sash",
                    ["kind"] = "component_family",
                    ["depends_on"] = new List<object> { "fam/leaf_handle" }
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "fam/leaf_handle",
                    ["kind"] = "component_family"
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "wall/W1",
                    ["kind"] = "wall"
                }
            };

            var sorted = SyncEngine.SortElementsTopologically(elements);
            var keys = sorted.Select(e => JsonCodec.GetString(e, "sync_key")).ToList();

            Assert.Equal(new[] { "wall/W1", "fam/leaf_handle", "fam/child_sash", "fam/parent_window" }, keys);

            // Cycle resilience: must still return all elements deterministically without hanging
            var cyclic = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "a",
                    ["kind"] = "family_instance",
                    ["parent_sync_key"] = "b"
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "b",
                    ["kind"] = "family_instance",
                    ["parent_sync_key"] = "a"
                }
            };
            var cyclicSorted = SyncEngine.SortElementsTopologically(cyclic);
            Assert.Equal(new[] { "a", "b" }, cyclicSorted.Select(e => JsonCodec.GetString(e, "sync_key")).ToList());
        }

        [Fact]
        public void BimBuilder_ResolveSymbolMatchIndex_NeverSilentlySubstitutesWhenStrict()
        {
            var candidates = new List<(string FamilyName, string TypeName)>
            {
                ("OtherDoor", "900x2100"),
                ("ADSK_Door", "800x2100"),
                ("ADSK_Door", "1000x2100")
            };

            // Strict mode: requested family+type missing -> -1 (NEVER silently pick OtherDoor:900x2100!)
            int strictIdx = BimBuilder.ResolveSymbolMatchIndex(candidates, "ADSK_Door", "900x2100", fallbackTypes: false, out bool strictFb);
            Assert.Equal(-1, strictIdx);
            Assert.False(strictFb);

            // Fallback mode: prefers same family (index 1) and flags usedFallback=true for warning emission
            int fbIdx = BimBuilder.ResolveSymbolMatchIndex(candidates, "ADSK_Door", "900x2100", fallbackTypes: true, out bool fbUsed);
            Assert.Equal(1, fbIdx);
            Assert.True(fbUsed);

            // Exact match: returns exact index with usedFallback=false
            int exactIdx = BimBuilder.ResolveSymbolMatchIndex(candidates, "ADSK_Door", "1000x2100", fallbackTypes: false, out bool exactFb);
            Assert.Equal(2, exactIdx);
            Assert.False(exactFb);
        }

        [Fact]
        public void BimBuilder_FamilyTemplates_ExcludeImperialAndRespectHostingCategory()
        {
            string root = Path.Combine("D:", "Templates");
            var genericCandidates = BimBuilder.FindFamilyTemplateCandidates("2026", root, string.Empty, string.Empty);
            Assert.NotEmpty(genericCandidates);
            Assert.DoesNotContain(genericCandidates, BimBuilder.IsImperialTemplatePath);

            Assert.True(BimBuilder.IsImperialTemplatePath(@"C:\ProgramData\Autodesk\RVT 2024\Family Templates\English-Imperial\Generic Model.rft"));
            Assert.True(BimBuilder.IsImperialTemplatePath(@"C:\ProgramData\Autodesk\RVT 2024\Family Templates\English_I\Generic Model.rft"));
            Assert.False(BimBuilder.IsImperialTemplatePath(@"C:\ProgramData\Autodesk\RVT 2024\Family Templates\Russian\Метрическая система, дверь.rft"));

            // Wall-hosted Door MUST resolve Door .rft (EN/RU) and NEVER fall back to Generic Model
            var doorCandidates = BimBuilder.FindFamilyTemplateCandidatesForCategory("OST_Doors", "wall_opening", "2026", root, string.Empty, string.Empty);
            Assert.Contains(doorCandidates, p => p.EndsWith("Metric Door.rft", StringComparison.OrdinalIgnoreCase));
            Assert.Contains(doorCandidates, p => p.EndsWith("Метрическая система, дверь.rft", StringComparison.OrdinalIgnoreCase));
            Assert.DoesNotContain(doorCandidates, p => p.IndexOf("Generic Model", StringComparison.OrdinalIgnoreCase) >= 0);
            Assert.DoesNotContain(doorCandidates, BimBuilder.IsImperialTemplatePath);

            // Face-based hosting must prioritize face-based .rft
            var faceCandidates = BimBuilder.FindFamilyTemplateCandidatesForCategory("OST_ElectricalFixtures", "face_based", "2026", root, string.Empty, string.Empty);
            Assert.Contains("face based", faceCandidates[0], StringComparison.OrdinalIgnoreCase);
        }

        [Fact]
        public void BimBuilder_SanitizeFamilyName_PreservesGostPunctuationAndStripsIllegalChars()
        {
            string gost = "ADSK_Окно_ОР_15-12_(ГОСТ_23166.1-2018)";
            Assert.Equal(gost, BimBuilder.SanitizeFamilyName(gost));

            string illegal = "Door: 900/2100 [Left] <Fire>?";
            string sanitized = BimBuilder.SanitizeFamilyName(illegal);
            Assert.DoesNotContain(":", sanitized);
            Assert.DoesNotContain("/", sanitized);
            Assert.DoesNotContain("[", sanitized);
            Assert.DoesNotContain("]", sanitized);
            Assert.DoesNotContain("<", sanitized);
            Assert.DoesNotContain(">", sanitized);
            Assert.DoesNotContain("?", sanitized);

            // Long ADSK name > 64 chars should NOT be truncated at 64 (cap is 128)
            string longName = "ADSK_Окно_Пластиковое_Двухстворчатое_Поворотно-Откидное_С_Фрамугой_1800x2100";
            Assert.True(longName.Length > 64);
            Assert.Equal(longName, BimBuilder.SanitizeFamilyName(longName));
        }

        [Fact]
        public void BimBuilder_ParameterGuidAndUnitConversion_WorkAccurately()
        {
            const string msskGuidStr = "9b3c4d5e-1111-4222-8333-abcdef012345";
            var expectedGuid = Guid.Parse(msskGuidStr);

            Assert.True(BimBuilder.TryExtractParameterGuid("guid:" + msskGuidStr, "02.01", out var g1));
            Assert.Equal(expectedGuid, g1);

            Assert.True(BimBuilder.TryExtractParameterGuid(msskGuidStr, "02.01", out var g2));
            Assert.Equal(expectedGuid, g2);

            var wrapped = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["guid"] = msskGuidStr,
                ["value"] = 900.0,
                ["unit"] = "mm"
            };
            Assert.True(BimBuilder.TryExtractParameterGuid("ADSK_Размер_Ширина", wrapped, out var g3));
            Assert.Equal(expectedGuid, g3);

            Assert.False(BimBuilder.TryExtractParameterGuid("Mark", "W-01", out _));

            // Exact Revit internal unit conversions
            Assert.True(BimBuilder.TryConvertUnitToRevitInternal(304.8, "mm", out double ftFromMm));
            Assert.Equal(1.0, ftFromMm, 6);

            Assert.True(BimBuilder.TryConvertUnitToRevitInternal(0.3048, "m", out double ftFromM));
            Assert.Equal(1.0, ftFromM, 6);

            Assert.True(BimBuilder.TryConvertUnitToRevitInternal(90.0, "deg", out double radFromDeg));
            Assert.Equal(Math.PI / 2.0, radFromDeg, 6);

            Assert.True(BimBuilder.TryConvertUnitToRevitInternal(0.3048 * 0.3048, "m2", out double sqFt));
            Assert.Equal(1.0, sqFt, 6);

            Assert.False(BimBuilder.TryConvertUnitToRevitInternal(42.0, "unknown", out double raw));
            Assert.Equal(42.0, raw, 6);
        }
    }
}
