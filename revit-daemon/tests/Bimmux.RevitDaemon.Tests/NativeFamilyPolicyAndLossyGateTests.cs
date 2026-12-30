using System;
using System.Collections.Generic;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public class NativeFamilyPolicyAndLossyGateTests
    {
        private static Dictionary<string, object> MakeParametricFamilyDef(string key, string name)
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["key"] = key,
                ["name"] = name,
                ["category"] = "OST_GenericModel",
                ["parameters"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["name"] = "Width", ["default"] = 600.0 },
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["name"] = "Depth", ["default"] = 300.0 },
                    new Dictionary<string, object>(StringComparer.Ordinal) { ["name"] = "Height", ["default"] = 3000.0 }
                },
                ["types"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["key"] = "Standard",
                        ["name"] = "Standard",
                        ["values"] = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["Width"] = 600.0,
                            ["Depth"] = 300.0,
                            ["Height"] = 3000.0
                        }
                    }
                },
                ["parametric"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["forms"] = new List<object>
                    {
                        new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["id"] = "body",
                            ["kind"] = "box_extrusion",
                            ["x0"] = "-Width/2",
                            ["x1"] = "Width/2",
                            ["y0"] = "-Depth/2",
                            ["y1"] = "Depth/2",
                            ["z0"] = "0",
                            ["z1"] = "Height"
                        }
                    }
                }
            };
        }

        [Fact]
        public void NormalizePolicy_DefaultsToExisting_AndRejectsInvalidValues()
        {
            Assert.Equal("existing", NativeFamilyPolicyHelper.NormalizePolicyOrThrow(null));
            Assert.Equal("existing", NativeFamilyPolicyHelper.NormalizePolicyOrThrow(""));
            Assert.Equal("existing", NativeFamilyPolicyHelper.NormalizePolicyOrThrow("  EXISTING "));
            Assert.Equal("new", NativeFamilyPolicyHelper.NormalizePolicyOrThrow("new"));
            Assert.Equal("replace", NativeFamilyPolicyHelper.NormalizePolicyOrThrow("Replace"));

            var ex = Assert.Throws<BimmuxException>(() => NativeFamilyPolicyHelper.NormalizePolicyOrThrow("overwrite_all"));
            Assert.Equal("INVALID_FAMILY_POLICY", ex.ErrorCode);
        }

        [Fact]
        public void IsBimmuxOwnedFamily_RecognizesOwnershipSchemaAndLegacyComments_ProtectsNativeAndAdopted()
        {
            // No provenance -> native / unowned
            Assert.False(NativeFamilyPolicyHelper.IsBimmuxOwnedFamily(null));
            Assert.False(NativeFamilyPolicyHelper.IsBimmuxOwnedFamily(null, new[] { "" }, new[] { "Studio standard family" }));

            // Explicit BimmuxOwnershipSchema on family or symbol -> owned
            Assert.True(NativeFamilyPolicyHelper.IsBimmuxOwnedFamily(ElementTracker.OriginOwnerBimmuxCreated));
            Assert.True(NativeFamilyPolicyHelper.IsBimmuxOwnedFamily(null, new[] { ElementTracker.OriginOwnerBimmuxCreated }));

            // Legacy [bimmux:owned] or OwnTypeMark in Type Comments -> owned
            Assert.True(NativeFamilyPolicyHelper.IsBimmuxOwnedFamily(null, null, new[] { "Facade [bimmux:owned]" }));
            Assert.True(NativeFamilyPolicyHelper.IsBimmuxOwnedFamily(null, null, new[] { BimBuilder.OwnTypeMark }));

            // Adopted native always wins -> NOT bimmux-owned
            Assert.False(NativeFamilyPolicyHelper.IsBimmuxOwnedFamily(
                ElementTracker.OriginOwnerAdoptedNative,
                new[] { ElementTracker.OriginOwnerBimmuxCreated },
                new[] { "[bimmux:owned]" }));
            Assert.False(NativeFamilyPolicyHelper.IsBimmuxOwnedFamily(
                null,
                new[] { ElementTracker.OriginOwnerAdoptedNative },
                new[] { "[bimmux:owned]" }));
        }

        [Fact]
        public void EvaluateFamilyPolicy_ProtectsUnownedNativeFamilyEvenWhenIncomingIsParametric()
        {
            var paramDef = MakeParametricFamilyDef("fam/pilaster", "Pilaster_A");
            Assert.True(BimBuilder.HasParametricForms(paramDef));

            // 1. Default policy (existing): NEVER overwrite unowned native family even though incoming has parametric forms
            Assert.True(BimBuilder.ShouldBlockFamilyOverwrite(
                paramDef,
                existingFamilyLoaded: true,
                existingIsBimmuxOwned: false,
                existingTrackedHash: null,
                familyPolicy: NativeFamilyPolicyHelper.PolicyExisting,
                out var existingDecision));
            Assert.Equal(NativeFamilyPolicyHelper.ActionReuseNative, existingDecision.Action);
            Assert.False(existingDecision.AllowCompileAndLoad);
            Assert.True(existingDecision.ReuseExisting);
            Assert.False(existingDecision.BlockAndSkip);

            // 2. Policy new: blocks collision with explicit NATIVE_FAMILY_COLLISION warning
            Assert.True(BimBuilder.ShouldBlockFamilyOverwrite(
                paramDef,
                existingFamilyLoaded: true,
                existingIsBimmuxOwned: false,
                existingTrackedHash: null,
                familyPolicy: NativeFamilyPolicyHelper.PolicyNew,
                out var newDecision));
            Assert.Equal(NativeFamilyPolicyHelper.ActionBlockedNative, newDecision.Action);
            Assert.False(newDecision.AllowCompileAndLoad);
            Assert.False(newDecision.ReuseExisting);
            Assert.True(newDecision.BlockAndSkip);
            Assert.Equal(NativeFamilyPolicyHelper.CodeNativeFamilyCollision, newDecision.WarningCode);

            // 3. Policy replace: explicit opt-in allows replacement and flags warning
            Assert.False(BimBuilder.ShouldBlockFamilyOverwrite(
                paramDef,
                existingFamilyLoaded: true,
                existingIsBimmuxOwned: false,
                existingTrackedHash: null,
                familyPolicy: NativeFamilyPolicyHelper.PolicyReplace,
                out var replaceDecision));
            Assert.Equal(NativeFamilyPolicyHelper.ActionReplaceNative, replaceDecision.Action);
            Assert.True(replaceDecision.AllowCompileAndLoad);
            Assert.True(replaceDecision.WarnOnReplace);
            Assert.Equal(NativeFamilyPolicyHelper.CodeNativeFamilyReplaced, replaceDecision.WarningCode);

            // 4. Existing bimmux-owned family -> normal update allowed
            Assert.False(BimBuilder.ShouldBlockFamilyOverwrite(
                paramDef,
                existingFamilyLoaded: true,
                existingIsBimmuxOwned: true,
                existingTrackedHash: "tier2:oldhash",
                familyPolicy: NativeFamilyPolicyHelper.PolicyExisting,
                out var ownedDecision));
            Assert.Equal(NativeFamilyPolicyHelper.ActionUpdateOwned, ownedDecision.Action);
            Assert.True(ownedDecision.AllowCompileAndLoad);

            // 5. Missing family -> create_new allowed under all policies
            Assert.False(BimBuilder.ShouldBlockFamilyOverwrite(
                paramDef,
                existingFamilyLoaded: false,
                existingIsBimmuxOwned: false,
                existingTrackedHash: null,
                familyPolicy: NativeFamilyPolicyHelper.PolicyNew,
                out var createDecision));
            Assert.Equal(NativeFamilyPolicyHelper.ActionCreateNew, createDecision.Action);
            Assert.True(createDecision.AllowCompileAndLoad);
        }

        [Fact]
        public void EvaluateFamilyPolicy_PreservesOwnedTier2WhenIncomingIsImportedMeshOnly()
        {
            var meshOnlyDef = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["key"] = "fam/imported_box",
                ["name"] = "Pilaster_A",
                ["provenance"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source_format"] = "rvt_import",
                    ["has_mesh_only"] = true
                },
                ["baked"] = new Dictionary<string, object>(StringComparer.Ordinal)
            };

            var decision = NativeFamilyPolicyHelper.EvaluateFamilyPolicy(
                NativeFamilyPolicyHelper.PolicyExisting,
                existingFamilyLoaded: true,
                existingIsBimmuxOwned: true,
                def: meshOnlyDef,
                existingTrackedHash: "tier2:0123456789abcdef");

            Assert.Equal(NativeFamilyPolicyHelper.ActionReuseNative, decision.Action);
            Assert.False(decision.AllowCompileAndLoad);
            Assert.Equal(NativeFamilyPolicyHelper.CodeProvenanceGuardPreserved, decision.WarningCode);
        }

        [Fact]
        public void CompareFamilyBounds_DetectsSizeOriginAndOrientationDiffs()
        {
            var existing = new FamilyBoundsMm(-300, -150, 0, 300, 150, 3000); // 600 x 300 x 3000, center (0, 0, 1500)

            // Within 5 mm tolerance
            var closeIncoming = new FamilyBoundsMm(-301, -150, 0, 301, 150, 3002);
            var closeDiff = NativeFamilyPolicyHelper.CompareFamilyBounds(existing, closeIncoming);
            Assert.NotNull(closeDiff);
            Assert.False(closeDiff.ExceedsTolerance);
            Assert.Equal(2.0, closeDiff.DxMm);
            Assert.Equal(2.0, closeDiff.DzMm);

            // Dimension mismatch > 5 mm
            var largerIncoming = new FamilyBoundsMm(-350, -150, 0, 350, 150, 3000); // 700 x 300 x 3000
            var sizeDiff = NativeFamilyPolicyHelper.CompareFamilyBounds(existing, largerIncoming);
            Assert.True(sizeDiff.ExceedsTolerance);
            Assert.Equal(100.0, sizeDiff.DxMm);
            Assert.Equal(0.0, sizeDiff.DyMm);
            Assert.Equal(0.0, sizeDiff.OriginDeltaMm);

            var warn = NativeFamilyPolicyHelper.BuildGeometryDiffWarning("fam/pilaster", "Pilaster_A", sizeDiff);
            Assert.Equal(NativeFamilyPolicyHelper.CodeNativeFamilyGeometryDiff, warn["code"]);
            Assert.Equal(100.0, warn["dx_mm"]);
            Assert.Equal(0.0, warn["origin_delta_mm"]);

            // Same size but shifted origin (corner-anchored [0..600] vs centered [-300..300])
            var shiftedIncoming = new FamilyBoundsMm(0, -150, 0, 600, 150, 3000);
            var originDiff = NativeFamilyPolicyHelper.CompareFamilyBounds(existing, shiftedIncoming);
            Assert.True(originDiff.ExceedsTolerance);
            Assert.Equal(0.0, originDiff.DxMm);
            Assert.Equal(300.0, originDiff.OriginDeltaMm);

            // 90-degree orientation swap (300 x 600 vs 600 x 300)
            var rotatedIncoming = new FamilyBoundsMm(-150, -300, 0, 150, 300, 3000);
            var rotDiff = NativeFamilyPolicyHelper.CompareFamilyBounds(existing, rotatedIncoming);
            Assert.True(rotDiff.ExceedsTolerance);
            Assert.True(rotDiff.OrientationSwapped);
        }

        [Fact]
        public void TryExtractIncomingFamilyBoundsMm_SupportsParametricAndBakedDefinitions()
        {
            var paramDef = MakeParametricFamilyDef("fam/pilaster", "Pilaster_A");
            var paramBounds = NativeFamilyPolicyHelper.TryExtractIncomingFamilyBoundsMm(paramDef);
            Assert.NotNull(paramBounds);
            Assert.Equal(600.0, paramBounds.SizeX, 1);
            Assert.Equal(300.0, paramBounds.SizeY, 1);
            Assert.Equal(3000.0, paramBounds.SizeZ, 1);

            var bakedDef = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["key"] = "fam/baked",
                ["name"] = "CW_Standard",
                ["baked"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["default"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["mesh"] = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["vertices"] = new List<object>
                            {
                                new List<object> { 0.0, 0.0, 0.0 },
                                new List<object> { 1200.0, 150.0, 2400.0 }
                            }
                        }
                    }
                }
            };
            var bakedBounds = NativeFamilyPolicyHelper.TryExtractIncomingFamilyBoundsMm(bakedDef);
            Assert.NotNull(bakedBounds);
            Assert.Equal(1200.0, bakedBounds.SizeX, 1);
            Assert.Equal(150.0, bakedBounds.SizeY, 1);
            Assert.Equal(2400.0, bakedBounds.SizeZ, 1);
        }

        [Fact]
        public void CountFamilyDefinitionInstances_AndBuildFamilyActionEntry_ProducesExpectedPlanRow()
        {
            var elements = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "inst/1", ["kind"] = "family_instance", ["family_ref"] = "fam/pilaster" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "inst/2", ["kind"] = "family_instance", ["family_name"] = "Pilaster_A" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "wall/1", ["kind"] = "wall", ["type_name"] = "CW_Standard" }
            };

            int count = NativeFamilyPolicyHelper.CountFamilyDefinitionInstances(elements, "fam/pilaster", "Pilaster_A");
            Assert.Equal(2, count);

            var diff = NativeFamilyPolicyHelper.CompareFamilyBounds(
                new FamilyBoundsMm(0, 0, 0, 600, 300, 3000),
                new FamilyBoundsMm(0, 0, 0, 620, 300, 3000));
            var entry = NativeFamilyPolicyHelper.BuildFamilyActionEntry(
                "Pilaster_A",
                "fam/pilaster",
                NativeFamilyPolicyHelper.ActionReuseNative,
                count,
                diff,
                NativeFamilyPolicyHelper.PolicyExisting);

            Assert.Equal("Pilaster_A", entry["family"]);
            Assert.Equal("reuse_native", entry["action"]);
            Assert.Equal(2, entry["instance_count"]);
            Assert.True(entry.ContainsKey("bbox_diff_mm"));
        }

        [Fact]
        public void LossyMetadataExtractionAndSummary_SupportsTopLevelAndExtensionsShapes()
        {
            var elements = new List<Dictionary<string, object>>();
            for (int i = 0; i < 8; i++)
            {
                elements.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = $"cw/{i}",
                    ["kind"] = "wall",
                    ["lossy"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["reasons"] = new List<object> { "curtain_mullion_override" },
                        ["summary"] = "Custom mullion profile simplified"
                    }
                });
            }
            for (int i = 0; i < 4; i++)
            {
                elements.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = $"fam/{i}",
                    ["kind"] = "family_instance",
                    ["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["lossy"] = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["reasons"] = new List<object> { "form_curve_tessellated" }
                        }
                    }
                });
            }
            elements.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "wall/clean",
                ["kind"] = "wall",
                ["lossy"] = false
            });

            var summary = NativeFamilyPolicyHelper.SummarizeLossyElements(elements);
            Assert.Equal(12, summary.Count);
            Assert.Equal(
                "Lossy: 12 element(s) simplified (8 curtain_mullion_override, 4 form_curve_tessellated)",
                summary.FormatSummaryLine());

            // Boolean true top-level lossy
            var boolEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "beam/1",
                ["kind"] = "beam",
                ["lossy"] = true
            };
            var boolInfo = NativeFamilyPolicyHelper.TryExtractElementLossy(boolEl);
            Assert.NotNull(boolInfo);
            Assert.Contains("unspecified", boolInfo.Reasons);
        }

        [Fact]
        public void LossyGate_BlocksTargetedCreatesAndUpdates_AllowsNoopsAndExplicitAllowLossy()
        {
            var lossyCreate = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "cw/facade_01",
                ["kind"] = "wall",
                ["lossy"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["reasons"] = new List<object> { "curtain_mullion_override" }
                }
            };
            var lossyNoop = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "fam/existing_01",
                ["kind"] = "family_instance",
                ["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["lossy"] = true
                }
            };
            var cleanUpdate = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "wall/interior_01",
                ["kind"] = "wall"
            };

            // 1. Targeted lossy create + allowLossy=false -> BLOCKED with REVIT_LOSSY_BLOCKED
            var blockedEx = NativeFamilyPolicyHelper.EvaluateLossyGate(
                new[]
                {
                    (lossyCreate, "create"),
                    (lossyNoop, "noop"),
                    (cleanUpdate, "update")
                },
                allowLossy: false);
            Assert.NotNull(blockedEx);
            Assert.Equal(NativeFamilyPolicyHelper.CodeRevitLossyBlocked, blockedEx.ErrorCode);
            Assert.Contains("1 targeted element(s)", blockedEx.Message, StringComparison.Ordinal);
            Assert.Contains("1 curtain_mullion_override", blockedEx.Message, StringComparison.Ordinal);
            Assert.Contains("--allow-lossy", blockedEx.Message, StringComparison.Ordinal);
            Assert.NotNull(blockedEx.Context);
            Assert.Equal(1, blockedEx.Context["count"]);

            // 2. allowLossy=true -> ALLOWED
            Assert.Null(NativeFamilyPolicyHelper.EvaluateLossyGate(
                new[] { (lossyCreate, "create") },
                allowLossy: true));

            // 3. Only noop lossy elements + clean update -> ALLOWED (never blocks unchanged elements)
            Assert.Null(NativeFamilyPolicyHelper.EvaluateLossyGate(
                new[]
                {
                    (lossyNoop, "noop"),
                    (cleanUpdate, "update")
                },
                allowLossy: false));
        }

        [Fact]
        public void LegacyTrackedFamilyDef_IsRecognizedAsBimmuxOwned_UnlessExplicitlyAdoptedNative()
        {
            // Legacy bimmux-generated family (written before BimmuxOwnershipSchema existed) has family_def:* sync_key
            Assert.True(NativeFamilyPolicyHelper.IsBimmuxOwnedFamily(
                familyOriginOwner: null,
                symbolOriginOwners: null,
                symbolTypeComments: null,
                familyTrackedSyncKey: "family_def:bimcraft/Pilaster_A"));

            // Explicit adopted_native on family or symbol still wins over legacy track key
            Assert.False(NativeFamilyPolicyHelper.IsBimmuxOwnedFamily(
                familyOriginOwner: ElementTracker.OriginOwnerAdoptedNative,
                symbolOriginOwners: null,
                symbolTypeComments: null,
                familyTrackedSyncKey: "family_def:bimcraft/Pilaster_A"));
            Assert.False(NativeFamilyPolicyHelper.IsBimmuxOwnedFamily(
                familyOriginOwner: null,
                symbolOriginOwners: new[] { ElementTracker.OriginOwnerAdoptedNative },
                symbolTypeComments: null,
                familyTrackedSyncKey: "family_def:bimcraft/Pilaster_A"));

            // Non-family_def:* sync key or null stays unowned native
            Assert.False(NativeFamilyPolicyHelper.IsBimmuxOwnedFamily(
                familyOriginOwner: null,
                symbolOriginOwners: null,
                symbolTypeComments: null,
                familyTrackedSyncKey: "wall/W1"));
            Assert.False(NativeFamilyPolicyHelper.IsBimmuxOwnedFamily(
                familyOriginOwner: null,
                symbolOriginOwners: null,
                symbolTypeComments: null,
                familyTrackedSyncKey: null));

            // Policy under --families existing and --families new updates legacy bimmux-owned families (no false collision)
            var paramDef = MakeParametricFamilyDef("fam/pilaster", "Pilaster_A");
            bool legacyOwned = NativeFamilyPolicyHelper.IsBimmuxOwnedFamily(
                null, null, null, "family_def:fam/pilaster");
            Assert.True(legacyOwned);

            var existingDecision = NativeFamilyPolicyHelper.EvaluateFamilyPolicy(
                NativeFamilyPolicyHelper.PolicyExisting,
                existingFamilyLoaded: true,
                existingIsBimmuxOwned: legacyOwned,
                def: paramDef,
                existingTrackedHash: "tier2:oldhash");
            Assert.Equal(NativeFamilyPolicyHelper.ActionUpdateOwned, existingDecision.Action);
            Assert.True(existingDecision.AllowCompileAndLoad);

            var newDecision = NativeFamilyPolicyHelper.EvaluateFamilyPolicy(
                NativeFamilyPolicyHelper.PolicyNew,
                existingFamilyLoaded: true,
                existingIsBimmuxOwned: legacyOwned,
                def: paramDef,
                existingTrackedHash: "tier2:oldhash");
            Assert.Equal(NativeFamilyPolicyHelper.ActionUpdateOwned, newDecision.Action);
            Assert.False(newDecision.BlockAndSkip);
        }

        [Fact]
        public void BlockedFamilyReference_DetectsRefRawAndSanitizedName_AndBuildsCollisionError()
        {
            var blockedRefs = new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "fam/pilaster" };
            var blockedNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
            {
                "Pilaster_A",
                BimBuilder.SanitizeFamilyName("Pilaster:A")
            };

            Assert.True(NativeFamilyPolicyHelper.IsBlockedFamilyReference(
                "fam/pilaster", null, blockedRefs, blockedNames, out var matchByRef));
            Assert.Equal("fam/pilaster", matchByRef);

            Assert.True(NativeFamilyPolicyHelper.IsBlockedFamilyReference(
                null, "pilaster_a", blockedRefs, blockedNames, out var matchByName));
            Assert.Equal("pilaster_a", matchByName);

            Assert.True(NativeFamilyPolicyHelper.IsBlockedFamilyReference(
                null, "Pilaster:A", blockedRefs, blockedNames, out var matchBySanitized));
            Assert.Equal("Pilaster:A", matchBySanitized);

            Assert.False(NativeFamilyPolicyHelper.IsBlockedFamilyReference(
                "fam/other", "CW_Standard", blockedRefs, blockedNames, out _));

            var ex = NativeFamilyPolicyHelper.BuildBlockedFamilyCollisionException("inst/pilaster_01", "Pilaster_A");
            Assert.Equal(NativeFamilyPolicyHelper.CodeNativeFamilyCollision, ex.ErrorCode);
            Assert.Equal("inst/pilaster_01", ex.SyncKey);
            Assert.Contains("--families new", ex.Message, StringComparison.Ordinal);
            Assert.Contains("--families existing", ex.Hint, StringComparison.Ordinal);
        }

        [Fact]
        public void CollectCandidateFamilyNames_IncludesTargetSanitizedRawAndLibraryRfaStem()
        {
            var names = NativeFamilyPolicyHelper.CollectCandidateFamilyNames(
                rawName: "Facade:Pilaster",
                sanitizedName: BimBuilder.SanitizeFamilyName("Facade:Pilaster"),
                targetFamily: "Studio_Pilaster",
                libraryPath: @"D:\Library\Native_Pilaster_A.rfa");

            Assert.Equal(4, names.Count);
            Assert.Equal("Studio_Pilaster", names[0]);
            Assert.Equal(BimBuilder.SanitizeFamilyName("Facade:Pilaster"), names[1]);
            Assert.Equal("Facade:Pilaster", names[2]);
            Assert.Equal("Native_Pilaster_A", names[3]);

            // Deduplicates case-insensitively
            var dedup = NativeFamilyPolicyHelper.CollectCandidateFamilyNames(
                rawName: "Pilaster_A",
                sanitizedName: "Pilaster_A",
                targetFamily: "pilaster_a",
                libraryPath: @"C:\Libs\PILASTER_A.rfa");
            Assert.Single(dedup);
            Assert.Equal("pilaster_a", dedup[0]);
        }

        [Fact]
        public void ComponentFamily_PolicyAndBoundsExtraction_ProtectUnownedNativeFamilies()
        {
            var compEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "comp/pilaster_01",
                ["kind"] = "component_family",
                ["family_name"] = "Pilaster_A",
                ["mesh"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["vertices"] = new List<object>
                    {
                        new List<object> { -300.0, -150.0, 0.0 },
                        new List<object> { 300.0, 150.0, 3000.0 }
                    }
                }
            };

            var bounds = NativeFamilyPolicyHelper.TryExtractElementBoundsMm(compEl, docUnitsToMm: 1.0);
            Assert.NotNull(bounds);
            Assert.Equal(600.0, bounds.SizeX, 1);
            Assert.Equal(300.0, bounds.SizeY, 1);
            Assert.Equal(3000.0, bounds.SizeZ, 1);

            var existingDecision = NativeFamilyPolicyHelper.EvaluateFamilyPolicy(
                NativeFamilyPolicyHelper.PolicyExisting, existingFamilyLoaded: true, existingIsBimmuxOwned: false);
            Assert.Equal(NativeFamilyPolicyHelper.ActionReuseNative, existingDecision.Action);
            Assert.False(existingDecision.AllowCompileAndLoad);

            var newDecision = NativeFamilyPolicyHelper.EvaluateFamilyPolicy(
                NativeFamilyPolicyHelper.PolicyNew, existingFamilyLoaded: true, existingIsBimmuxOwned: false);
            Assert.Equal(NativeFamilyPolicyHelper.ActionBlockedNative, newDecision.Action);
            Assert.Equal(NativeFamilyPolicyHelper.CodeNativeFamilyCollision, newDecision.WarningCode);

            var replaceDecision = NativeFamilyPolicyHelper.EvaluateFamilyPolicy(
                NativeFamilyPolicyHelper.PolicyReplace, existingFamilyLoaded: true, existingIsBimmuxOwned: false);
            Assert.Equal(NativeFamilyPolicyHelper.ActionReplaceNative, replaceDecision.Action);
            Assert.True(replaceDecision.AllowCompileAndLoad);
        }
    }
}
