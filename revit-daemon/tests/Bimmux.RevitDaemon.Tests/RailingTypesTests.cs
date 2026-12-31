using System;
using System.Collections.Generic;
using System.Linq;
using Bimmux.RevitDaemon;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public sealed class RailingTypesTests
    {
        [Fact]
        public void ParseRailingSpec_ExpandsLegacyHeightAndSpacing()
        {
            var raw = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["height_mm"] = 1050.0,
                ["spacing_mm"] = 120.0
            };

            Assert.True(BimBuilder.TryParseRailingSpec(raw, out var spec));
            Assert.Equal(1050.0, spec.EffectiveHeightMm, 3);
            Assert.Single(spec.Rails);
            Assert.Equal("Top Rail", spec.Rails[0].Name);
            Assert.False(spec.Rails[0].IsCircle);
            Assert.Equal(50.0, spec.Rails[0].WidthMm, 3);
            Assert.Equal(50.0, spec.Rails[0].DepthMm, 3);
            Assert.Equal(1050.0, spec.Rails[0].HeightMm, 3);

            Assert.Single(spec.Posts);
            Assert.True(spec.Posts[0].IsBaluster);
            Assert.Equal(20.0, spec.Posts[0].WidthMm, 3);
            Assert.Equal(20.0, spec.Posts[0].DepthMm, 3);
            Assert.Equal(120.0, spec.Posts[0].SpacingMm, 3);
            Assert.Equal("Top Rail", spec.Posts[0].TopRail);
        }

        [Fact]
        public void ParseRailingSystemType_AcceptsNestedSpecAndRejectsOtherKinds()
        {
            var sysWall = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "wall",
                ["name"] = "W1",
                ["height_mm"] = 1000.0
            };
            Assert.False(BimBuilder.TryParseRailingSystemTypeSpec(sysWall, out _));

            var sysRail = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "railing",
                ["name"] = "Terrace Guard",
                ["height_mm"] = 1100.0,
                ["railing"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["rails"] = new List<object>
                    {
                        new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["name"] = "Handrail",
                            ["shape"] = "circle",
                            ["width_mm"] = 48.0,
                            ["height_mm"] = 1100.0,
                            ["material"] = "Stainless Steel"
                        }
                    }
                }
            };

            Assert.True(BimBuilder.TryParseRailingSystemTypeSpec(sysRail, out var spec));
            Assert.Equal(1100.0, spec.EffectiveHeightMm, 3);
            Assert.Single(spec.Rails);
            Assert.True(spec.Rails[0].IsCircle);
            Assert.Equal(48.0, spec.Rails[0].WidthMm, 3);
            Assert.Equal(48.0, spec.Rails[0].DepthMm, 3);
            Assert.Equal("Stainless Steel", spec.Rails[0].Material);
        }

        [Fact]
        public void ParseRailingSpec_SupportsInlineDetectionAndInvalidRejection()
        {
            var emptyEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "railing",
                ["type_name"] = "Missing"
            };
            Assert.False(BimBuilder.HasInlineRailingTypeSpec(emptyEl));

            var inlineEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "railing",
                ["type_name"] = "Inline Rail",
                ["railing_type"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["height_mm"] = 950.0,
                    ["spacing_mm"] = 110.0
                }
            };
            Assert.True(BimBuilder.HasInlineRailingTypeSpec(inlineEl));

            Assert.False(BimBuilder.TryParseRailingSpec(new Dictionary<string, object>(StringComparer.Ordinal), out _));
            Assert.False(BimBuilder.TryParseRailingSpec(new Dictionary<string, object>(StringComparer.Ordinal) { ["height_mm"] = -10.0 }, out _));
        }

        [Fact]
        public void BuildRailingRevitPlan_MapsRailsPostsBalustersAndOffsetsAccurately()
        {
            var raw = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["height_mm"] = 1100.0,
                ["rails"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Top Rail",
                        ["shape"] = "rectangle",
                        ["width_mm"] = 60.0,
                        ["depth_mm"] = 40.0,
                        ["height_mm"] = 1100.0,
                        ["offset_mm"] = 15.0,
                        ["material"] = "Steel"
                    },
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Bottom Rail",
                        ["shape"] = "rectangle",
                        ["width_mm"] = 40.0,
                        ["depth_mm"] = 20.0,
                        ["height_mm"] = 120.0,
                        ["material"] = "Steel"
                    }
                },
                ["posts"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Main Post",
                        ["kind"] = "post",
                        ["shape"] = "rectangle",
                        ["width_mm"] = 50.0,
                        ["depth_mm"] = 50.0,
                        ["spacing_mm"] = 1200.0,
                        ["top_rail"] = "Top Rail",
                        ["material"] = "Steel"
                    },
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Picket",
                        ["kind"] = "baluster",
                        ["shape"] = "circle",
                        ["width_mm"] = 16.0,
                        ["spacing_mm"] = 120.0,
                        ["justify"] = "center",
                        ["bottom_rail"] = "Bottom Rail",
                        ["bottom_offset_mm"] = 5.0,
                        ["top_rail"] = "Top Rail",
                        ["top_offset_mm"] = -3.0,
                        ["offset_mm"] = 10.0,
                        ["material"] = "Steel"
                    }
                }
            };

            Assert.True(BimBuilder.TryParseRailingSpec(raw, out var spec));
            var plan = BimBuilder.BuildRailingRevitPlan(spec);

            Assert.Equal(1100.0, plan.HeightMm, 3);
            Assert.Equal(2, plan.Rails.Count);
            // CenterHeight = TopHeight - Depth/2
            Assert.Equal(1080.0, plan.Rails[0].CenterHeightMm, 3);
            Assert.Equal(15.0, plan.Rails[0].OffsetMm, 3);
            Assert.Equal(110.0, plan.Rails[1].CenterHeightMm, 3);

            // Start / Corner / End posts
            Assert.NotNull(plan.StartPost);
            Assert.NotNull(plan.CornerPost);
            Assert.NotNull(plan.EndPost);
            Assert.Null(plan.StartPost.BaseRef);
            Assert.Equal(0.0, plan.StartPost.BaseOffsetMm, 3);
            Assert.Equal("Top Rail", plan.StartPost.TopRef);
            Assert.Equal(-20.0, plan.StartPost.TopOffsetMm, 3);

            // 1200 / 120 = 10 subdivisions -> 9 balusters + 1 post in main pattern
            Assert.Equal(10, plan.Pattern.Count);
            Assert.Equal("centre", plan.Justification);
            Assert.Equal(0.0, plan.PatternEndSpaceMm, 3);

            var bal = plan.Pattern[0];
            Assert.True(bal.IsCircle);
            Assert.False(bal.IsPost);
            Assert.Equal(120.0, bal.DistanceMm, 3);
            Assert.Equal("Bottom Rail", bal.BaseRef);
            // Bottom rail centered at 110 with depth 20 -> top of bottom rail is +10, plus +5 offset = +15
            Assert.Equal(15.0, bal.BaseOffsetMm, 3);
            Assert.Equal("Top Rail", bal.TopRef);
            // Top rail centered at 1080 with depth 40 -> underside is -20, plus -3 offset = -23
            Assert.Equal(-23.0, bal.TopOffsetMm, 3);
            Assert.Equal(10.0, bal.OffsetMm, 3);

            var midPost = plan.Pattern[9];
            Assert.True(midPost.IsPost);
            Assert.Equal(120.0, midPost.DistanceMm, 3);
            Assert.Empty(plan.Simplifications);
        }

        [Fact]
        public void BuildRailingRevitPlan_MapsGlassPanelWithPostSpacing_AndWarnsWithoutSpacing()
        {
            var withPosts = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["height_mm"] = 1000.0,
                ["rails"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Top Rail",
                        ["shape"] = "circle",
                        ["width_mm"] = 50.0,
                        ["height_mm"] = 1000.0
                    }
                },
                ["posts"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Post",
                        ["kind"] = "post",
                        ["shape"] = "circle",
                        ["width_mm"] = 48.0,
                        ["spacing_mm"] = 1200.0,
                        ["top_rail"] = "Top Rail"
                    }
                },
                ["panel"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["thickness_mm"] = 12.0,
                    ["bottom_mm"] = 100.0,
                    ["top_rail"] = "Top Rail",
                    ["top_gap_mm"] = 20.0,
                    ["side_gap_mm"] = 20.0,
                    ["material"] = "Glass"
                }
            };

            Assert.True(BimBuilder.TryParseRailingSpec(withPosts, out var specWithPosts));
            var plan = BimBuilder.BuildRailingRevitPlan(specWithPosts);
            Assert.Equal(2, plan.Pattern.Count);
            Assert.True(plan.Pattern[0].IsPanel);
            Assert.Equal(12.0, plan.Pattern[0].WidthMm, 3);
            // Panel width = 1200 - 48 - 2*20 = 1112 mm
            Assert.Equal(1112.0, plan.Pattern[0].DepthMm, 3);
            Assert.Equal(600.0, plan.Pattern[0].DistanceMm, 3);
            Assert.Equal(100.0, plan.Pattern[0].BaseOffsetMm, 3);
            Assert.Equal("Top Rail", plan.Pattern[0].TopRef);
            // Top rail depth 50 -> underside at -25, minus 20 top_gap = -45
            Assert.Equal(-45.0, plan.Pattern[0].TopOffsetMm, 3);
            Assert.Equal("Glass", plan.Pattern[0].Material);
            Assert.True(plan.Pattern[1].IsPost);
            Assert.Equal(600.0, plan.Pattern[1].DistanceMm, 3);
            Assert.Empty(plan.Simplifications);

            // Frameless glass-only panel without post spacing_mm is synthesized as a continuous rail (ARC-255).
            var frameless = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["height_mm"] = 1100.0,
                ["panel"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["thickness_mm"] = 15.0,
                    ["bottom_mm"] = 50.0,
                    ["material"] = "Glass"
                }
            };
            Assert.True(BimBuilder.TryParseRailingSpec(frameless, out var specFrameless));
            var framelessPlan = BimBuilder.BuildRailingRevitPlan(specFrameless);
            Assert.Empty(framelessPlan.Pattern);
            var synthRail = Assert.Single(framelessPlan.Rails);
            Assert.True(synthRail.IsSynthesizedPanel);
            Assert.Equal(15.0, synthRail.WidthMm, 3);
            Assert.Equal(1050.0, synthRail.DepthMm, 3);
            Assert.Equal(575.0, synthRail.CenterHeightMm, 3);
            Assert.Equal("Glass", synthRail.Material);
            Assert.Empty(framelessPlan.Simplifications);
        }

        [Fact]
        public void BuildRailingRevitPlan_HandlesSkipEndsStairStepsAndSimplifications()
        {
            var raw = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["height_mm"] = 1000.0,
                ["transition"] = "gooseneck",
                ["rails"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Top:Rail",
                        ["width_mm"] = 50.0,
                        ["depth_mm"] = 40.0,
                        ["height_mm"] = 1000.0,
                        ["extend_start_mm"] = 100.0,
                        ["bend_mm"] = 25.0
                    }
                },
                ["posts"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Post",
                        ["kind"] = "post",
                        ["width_mm"] = 40.0,
                        ["spacing_mm"] = 0.0,
                        ["skip_ends"] = true,
                        ["skip_landings"] = true
                    },
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Tread Baluster",
                        ["kind"] = "baluster",
                        ["width_mm"] = 20.0,
                        ["spacing_mm"] = 150.0,
                        ["steps"] = 1
                    }
                }
            };

            Assert.True(BimBuilder.TryParseRailingSpec(raw, out var spec));
            var plan = BimBuilder.BuildRailingRevitPlan(spec);

            Assert.Equal("Top_Rail", plan.Rails[0].Name);
            Assert.Null(plan.StartPost);
            Assert.Null(plan.CornerPost);
            Assert.Null(plan.EndPost);
            Assert.True(plan.UseBalusterPerTread);
            Assert.Equal(1, plan.BalusterPerTreadNumber);
            Assert.NotNull(plan.PerTreadBaluster);
            Assert.Contains(plan.Simplifications, s => s.IndexOf("transition='gooseneck'", StringComparison.OrdinalIgnoreCase) >= 0);
            Assert.Contains(plan.Simplifications, s => s.IndexOf("extend_start_mm", StringComparison.OrdinalIgnoreCase) >= 0);
            Assert.Contains(plan.Simplifications, s => s.IndexOf("bend_mm", StringComparison.OrdinalIgnoreCase) >= 0);
            Assert.Contains(plan.Simplifications, s => s.IndexOf("skip_landings", StringComparison.OrdinalIgnoreCase) >= 0);
        }

        [Fact]
        public void PlanHash_IsStableAcrossRoundTripAndDetectsRealEdits()
        {
            var raw = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["height_mm"] = 1050.0,
                ["rails"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Top Rail",
                        ["shape"] = "circle",
                        ["width_mm"] = 48.0,
                        ["height_mm"] = 1050.0,
                        ["extend_start_mm"] = 80.0, // unsupported on non-continuous rail
                        ["material"] = "Steel"
                    }
                },
                ["posts"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Post",
                        ["kind"] = "post",
                        ["shape"] = "rectangle",
                        ["width_mm"] = 40.0,
                        ["depth_mm"] = 40.0,
                        ["spacing_mm"] = 1200.0,
                        ["top_rail"] = "Top Rail",
                        ["material"] = "Steel"
                    }
                },
                ["panel"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["thickness_mm"] = 12.0,
                    ["bottom_mm"] = 80.0,
                    ["top_rail"] = "Top Rail",
                    ["top_gap_mm"] = 15.0,
                    ["side_gap_mm"] = 20.0,
                    ["material"] = "Glass"
                }
            };

            Assert.True(BimBuilder.TryParseRailingSpec(raw, out var spec1));
            var plan1 = BimBuilder.BuildRailingRevitPlan(spec1);
            string hash1 = BimBuilder.ComputeRailingPlanHash(plan1);
            Assert.Equal(12, hash1.Length);

            // Round-trip through pulled system_types dictionary must produce the exact same plan hash (noop on re-apply).
            var pulledSysType = BimBuilder.BuildPulledRailingSystemTypeDict("Glass Guard", spec1);
            Assert.Equal("railing", pulledSysType["kind"]);
            Assert.Equal("Glass Guard", pulledSysType["name"]);
            Assert.True(BimBuilder.TryParseRailingSystemTypeSpec(pulledSysType, out var specPulled));
            var planPulled = BimBuilder.BuildRailingRevitPlan(specPulled);
            string hashPulled = BimBuilder.ComputeRailingPlanHash(planPulled);
            Assert.Equal(hash1, hashPulled);

            // Changing height changes the hash.
            specPulled.Rails[0].HeightMm = 1150.0;
            specPulled.HeightMm = 1150.0;
            string hashEditedHeight = BimBuilder.ComputeRailingPlanHash(BimBuilder.BuildRailingRevitPlan(specPulled));
            Assert.NotEqual(hash1, hashEditedHeight);
        }

        [Fact]
        public void OwnRailingTypeMarkAndNaming_WorkDeterministically()
        {
            string mark = BimBuilder.FormatOwnRailingTypeMark("abcdef012345");
            Assert.Equal("bimmux:railing:abcdef012345", mark);
            Assert.True(BimBuilder.TryParseOwnRailingTypeMark(mark, out var parsedHash));
            Assert.Equal("abcdef012345", parsedHash);

            Assert.False(BimBuilder.TryParseOwnRailingTypeMark("User custom comment", out _));
            Assert.False(BimBuilder.TryParseOwnRailingTypeMark(null, out _));

            // Suffix added only when plain name is taken by a foreign type.
            var existing = new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "Glass Guard" };
            string picked = BimBuilder.PickOwnTypeName("Glass Guard", "1100", existing.Contains, _ => false);
            Assert.Equal("Glass Guard (1100)", picked);

            // Reuses plain name when it fits (our own type).
            string reused = BimBuilder.PickOwnTypeName("Glass Guard", "1100", existing.Contains, n => n == "Glass Guard");
            Assert.Equal("Glass Guard", reused);

            Assert.Equal("D48", BimBuilder.FormatRailingProfileTypeName(true, 48.0, 48.0));
            Assert.Equal("60x40", BimBuilder.FormatRailingProfileTypeName(false, 60.0, 40.0));
            Assert.Equal("40x40 - Steel", BimBuilder.FormatRailingBalusterTypeName(false, 40.0, 40.0, "Steel"));
            Assert.Equal("T12x1112 - Glass", BimBuilder.FormatRailingPanelTypeName(12.0, 1112.0, "Glass"));
        }

        [Fact]
        public void FindRailingTemplateCandidates_ExcludesImperialAndIncludesEnAndRu()
        {
            var profileCandidates = BimBuilder.FindRailingTemplateCandidates(
                BimBuilder.RailingTemplateKind.RailProfile,
                "2025",
                @"C:\ProgramData\Autodesk\RVT 2025\Family Templates\English-Imperial",
                null,
                @"C:\ProgramData");

            Assert.NotEmpty(profileCandidates);
            Assert.DoesNotContain(profileCandidates, p => p.IndexOf("Imperial", StringComparison.OrdinalIgnoreCase) >= 0);
            Assert.Contains(profileCandidates, p => p.EndsWith(@"English\Metric Profile-Rail.rft", StringComparison.OrdinalIgnoreCase));
            Assert.Contains(profileCandidates, p => p.EndsWith(@"Russian\Метрическая система, профиль-Направляющая.rft", StringComparison.OrdinalIgnoreCase));

            var postCandidates = BimBuilder.FindRailingTemplateCandidates(
                BimBuilder.RailingTemplateKind.BalusterPost,
                "2024",
                null,
                @"C:\Templates",
                null);
            Assert.Contains(postCandidates, p => p.EndsWith("Metric Baluster-Post.rft", StringComparison.OrdinalIgnoreCase));
            Assert.Contains(postCandidates, p => p.EndsWith("Метрическая система, балясина-Стойка.rft", StringComparison.OrdinalIgnoreCase));

            var panelCandidates = BimBuilder.FindRailingTemplateCandidates(
                BimBuilder.RailingTemplateKind.BalusterPanel,
                "2024",
                null,
                @"C:\Templates",
                null);
            Assert.Contains(panelCandidates, p => p.EndsWith("Metric Baluster-Panel.rft", StringComparison.OrdinalIgnoreCase));
            Assert.Contains(panelCandidates, p => p.EndsWith("Метрическая система, балясина-Панель.rft", StringComparison.OrdinalIgnoreCase));
        }

        [Theory]
        [InlineData("spread", true)]
        [InlineData("start", false)]
        public void BuildRailingRevitPlan_WithoutPosts_SpreadBalustersStandAtEnds(string justify, bool atEnds)
        {
            var spec = new BimBuilder.RailingTypeSpecModel { HeightMm = 950.0 };
            spec.Posts.Add(new BimBuilder.RailingPostSpec
            {
                Name = "Baluster",
                IsBaluster = true,
                WidthMm = 20.0,
                SpacingMm = 150.0,
                Justify = justify
            });

            var plan = BimBuilder.BuildRailingRevitPlan(spec);

            Assert.Single(plan.Pattern);
            Assert.Equal(atEnds, plan.StartPost != null);
            Assert.Equal(atEnds, plan.CornerPost != null);
            Assert.Equal(atEnds, plan.EndPost != null);
        }

        private static Dictionary<string, object> InlineRailing(string syncKey, double spacingMm, string side = null)
        {
            var el = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = syncKey,
                ["kind"] = "railing",
                ["railing_type"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["height_mm"] = 900.0,
                    ["spacing_mm"] = spacingMm
                }
            };
            if (side != null)
                el["side"] = side;
            return el;
        }

        [Fact]
        public void OwnRailingType_IsNotRewritten_WhileAnUnchangedRailingUsesIt()
        {
            // Both railings are 900 mm high and have no type name, so both start from the name "bimmux Railing 900".
            var before = BimBuilder.CollectWantedRailingPlans(new Dictionary<string, object>
            {
                ["elements"] = new List<object> { InlineRailing("rail/1", 150.0), InlineRailing("rail/2", 150.0) }
            });
            string stored = before.HashBySyncKey["rail/1"];
            Assert.Equal(stored, before.HashBySyncKey["rail/2"]);

            // Only the second one changes.
            var after = BimBuilder.CollectWantedRailingPlans(new Dictionary<string, object>
            {
                ["elements"] = new List<object> { InlineRailing("rail/1", 150.0), InlineRailing("rail/2", 100.0) }
            });
            string changed = after.HashBySyncKey["rail/2"];
            Assert.NotEqual(stored, changed);

            Assert.False(BimBuilder.CanRewriteOwnRailingType(
                stored, changed, new[] { after.HashBySyncKey["rail/1"], changed }, after.Hashes));
            // In a batched apply the railing that wants the present plan may not use the type yet.
            Assert.False(BimBuilder.CanRewriteOwnRailingType(stored, changed, new[] { changed }, after.Hashes));
        }

        [Fact]
        public void OwnRailingType_IsRewritten_OnlyWhenAllItsRailingsWantTheNewPlan()
        {
            var wanted = new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "new" };

            Assert.True(BimBuilder.CanRewriteOwnRailingType("old", "new", new[] { "new", "new" }, wanted));
            Assert.True(BimBuilder.CanRewriteOwnRailingType("old", "new", new string[0], wanted));
            Assert.True(BimBuilder.CanRewriteOwnRailingType("!old", "new", new[] { "new" }, wanted));
            // A railing that the IR does not describe keeps its look.
            Assert.False(BimBuilder.CanRewriteOwnRailingType("old", "new", new[] { "new", null }, wanted));
        }

        [Fact]
        public void CollectWantedRailingPlans_ReadsNamedAndInlineTypes()
        {
            var inline = InlineRailing("rail/inline", 100.0, side: "both");
            inline["type_name"] = "Picket";
            var wanted = BimBuilder.CollectWantedRailingPlans(new Dictionary<string, object>
            {
                ["system_types"] = new List<object>
                {
                    new Dictionary<string, object>
                    {
                        ["kind"] = "railing",
                        ["name"] = "Picket",
                        ["railing"] = new Dictionary<string, object> { ["height_mm"] = 1100.0, ["spacing_mm"] = 120.0 }
                    }
                },
                ["elements"] = new List<object>
                {
                    new Dictionary<string, object> { ["sync_key"] = "rail/named", ["kind"] = "railing", ["type_name"] = "picket" },
                    new Dictionary<string, object> { ["sync_key"] = "rail/library", ["kind"] = "railing", ["type_name"] = "Other" },
                    inline
                }
            });

            Assert.Equal(2, wanted.Hashes.Count);
            Assert.NotEqual(wanted.HashBySyncKey["rail/named"], wanted.HashBySyncKey["rail/inline"]);
            Assert.False(wanted.HashBySyncKey.ContainsKey("rail/library"));
            Assert.Equal(new[] { "rail/inline" }, wanted.BothSidesSyncKeys);
            Assert.Empty(BimBuilder.CollectWantedRailingPlans(null).Hashes);
        }

        [Fact]
        public void IncompleteRailingTypeMark_NeverEqualsTheFinishedOne()
        {
            Assert.True(BimBuilder.TryParseOwnRailingTypeMark(BimBuilder.FormatOwnRailingTypeMark("abc", incomplete: true), out var broken));
            Assert.True(BimBuilder.TryParseOwnRailingTypeMark(BimBuilder.FormatOwnRailingTypeMark("abc"), out var finished));

            Assert.True(BimBuilder.IsIncompleteRailingHash(broken));
            Assert.False(BimBuilder.IsIncompleteRailingHash(finished));
            Assert.NotEqual(finished, broken);
        }
    }
}
