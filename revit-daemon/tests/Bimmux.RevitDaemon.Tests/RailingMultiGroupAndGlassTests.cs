using System;
using System.Collections.Generic;
using System.Linq;
using Bimmux.RevitDaemon;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public sealed class RailingMultiGroupAndGlassTests
    {
        private const string HostRef = "Host";
        private const long InvalidId = -1;

        /// <summary>
        /// Simulates both empirically verified Revit <c>BalusterInfo</c> / <c>BalusterPattern</c> API constraints:
        /// 1. Assigning <c>BalusterFamilyId</c> resets <c>BaseReferenceName</c>/<c>TopReferenceName</c> if called after them,
        ///    and rail references cannot be bound while <c>BalusterFamilyId == InvalidId</c> (Revit 2024 ordering rule).
        /// 2. Only row 0 (<c>RowIndex == 0</c>) can directly bind non-<c>Host</c> rail references; writing them on rows
        ///    <c>&gt; 0</c> silently resets them back to <c>"Host"</c>, whereas <c>DuplicateSlot(0)</c> copies row 0 intact
        ///    into row 1 (<c>cdbc137</c> workaround).
        /// </summary>
        private sealed class FakeRevit2024BalusterSlot : RailingPatternHelper.IBalusterSlotWriter
        {
            public int RowIndex { get; set; }
            public long BalusterFamilyId { get; private set; } = InvalidId;
            public string BaseReferenceName { get; private set; } = HostRef;
            public double BaseOffsetFeet { get; private set; }
            public string TopReferenceName { get; private set; } = HostRef;
            public double TopOffsetFeet { get; private set; }
            public double LateralOffsetFeet { get; private set; }
            public double DistanceFromPreviousFeet { get; private set; }
            public string Name { get; private set; } = string.Empty;
            public List<List<string>> WriteCycles { get; } = new List<List<string>>();
            public List<string> OrderingViolations { get; } = new List<string>();
            public int DirectWritesOnNonZeroRow { get; private set; }

            private List<string> ActiveCycle()
            {
                if (WriteCycles.Count == 0)
                    WriteCycles.Add(new List<string>());
                return WriteCycles[WriteCycles.Count - 1];
            }

            public FakeRevit2024BalusterSlot CloneForDuplicate(int newRowIndex) =>
                new FakeRevit2024BalusterSlot
                {
                    RowIndex = newRowIndex,
                    BalusterFamilyId = BalusterFamilyId,
                    BaseReferenceName = BaseReferenceName,
                    BaseOffsetFeet = BaseOffsetFeet,
                    TopReferenceName = TopReferenceName,
                    TopOffsetFeet = TopOffsetFeet,
                    LateralOffsetFeet = LateralOffsetFeet,
                    DistanceFromPreviousFeet = DistanceFromPreviousFeet,
                    Name = Name
                };

            public void SetBalusterFamilyId(long familySymbolId)
            {
                if (RowIndex > 0)
                    DirectWritesOnNonZeroRow++;
                // Each BalusterFamilyId assignment starts a fresh write cycle and clears stale rail refs (as Revit does).
                var cycle = new List<string> { "BalusterFamilyId" };
                WriteCycles.Add(cycle);
                BalusterFamilyId = familySymbolId;
                BaseReferenceName = HostRef;
                TopReferenceName = HostRef;
            }

            public void SetBaseReferenceName(string referenceName)
            {
                if (RowIndex > 0)
                {
                    DirectWritesOnNonZeroRow++;
                    OrderingViolations.Add($"BaseReferenceName written directly on row {RowIndex} (> 0); Revit resets to Host");
                    BaseReferenceName = HostRef;
                    return;
                }
                ActiveCycle().Add("BaseReferenceName");
                if (BalusterFamilyId == InvalidId || !ActiveCycle().Contains("BalusterFamilyId"))
                {
                    OrderingViolations.Add("BaseReferenceName assigned before BalusterFamilyId");
                    BaseReferenceName = HostRef;
                    return;
                }
                BaseReferenceName = referenceName;
            }

            public void SetBaseOffsetFeet(double offsetFeet)
            {
                if (RowIndex > 0) DirectWritesOnNonZeroRow++;
                ActiveCycle().Add("BaseOffset");
                BaseOffsetFeet = offsetFeet;
            }

            public void SetTopReferenceName(string referenceName)
            {
                if (RowIndex > 0)
                {
                    DirectWritesOnNonZeroRow++;
                    OrderingViolations.Add($"TopReferenceName written directly on row {RowIndex} (> 0); Revit resets to Host");
                    TopReferenceName = HostRef;
                    return;
                }
                ActiveCycle().Add("TopReferenceName");
                if (BalusterFamilyId == InvalidId || !ActiveCycle().Contains("BalusterFamilyId"))
                {
                    OrderingViolations.Add("TopReferenceName assigned before BalusterFamilyId");
                    TopReferenceName = HostRef;
                    return;
                }
                TopReferenceName = referenceName;
            }

            public void SetTopOffsetFeet(double offsetFeet)
            {
                if (RowIndex > 0) DirectWritesOnNonZeroRow++;
                ActiveCycle().Add("TopOffset");
                TopOffsetFeet = offsetFeet;
            }

            public void SetLateralOffsetFeet(double offsetFeet)
            {
                if (RowIndex > 0) DirectWritesOnNonZeroRow++;
                ActiveCycle().Add("LateralOffset");
                LateralOffsetFeet = offsetFeet;
            }

            public void SetDistanceFromPreviousFeet(double distanceFeet)
            {
                if (RowIndex > 0) DirectWritesOnNonZeroRow++;
                ActiveCycle().Add("DistanceFromPrevious");
                DistanceFromPreviousFeet = distanceFeet;
            }

            public void SetName(string name)
            {
                if (RowIndex > 0) DirectWritesOnNonZeroRow++;
                ActiveCycle().Add("Name");
                Name = name;
            }
        }

        private sealed class FakeRevit2024BalusterPattern : RailingPatternHelper.IBalusterPatternWriter
        {
            public List<FakeRevit2024BalusterSlot> Slots { get; } = new List<FakeRevit2024BalusterSlot>
            {
                new FakeRevit2024BalusterSlot { RowIndex = 0 }
            };
            public List<int> DuplicatedIndices { get; } = new List<int>();

            public int Count => Slots.Count;

            public RailingPatternHelper.IBalusterSlotWriter GetSlot(int index) => Slots[index];

            public RailingPatternHelper.IBalusterSlotWriter DuplicateSlot(int index)
            {
                DuplicatedIndices.Add(index);
                var copy = Slots[index].CloneForDuplicate(index + 1);
                Slots.Insert(index + 1, copy);
                for (int r = 0; r < Slots.Count; r++)
                    Slots[r].RowIndex = r;
                return copy;
            }

            public void RemoveSlot(int index)
            {
                Slots.RemoveAt(index);
                for (int r = 0; r < Slots.Count; r++)
                    Slots[r].RowIndex = r;
            }

            public void ClearFirstSlot()
            {
                if (Slots.Count > 0)
                    Slots[0].SetBalusterFamilyId(InvalidId);
            }
        }

        [Fact]
        public void GlassOnlyRailing_SynthesizesContinuousRailWithPanelProfileAndMaterial()
        {
            var raw = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["height_mm"] = 1100.0,
                ["rails"] = new List<object>(),
                ["posts"] = new List<object>(),
                ["panel"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["thickness_mm"] = 16.0,
                    ["bottom_offset_mm"] = 80.0,
                    ["offset_mm"] = 10.0,
                    ["material"] = "Mat_GlassClear"
                }
            };

            Assert.True(BimBuilder.TryParseRailingSpec(raw, out var spec));
            var plan = BimBuilder.BuildRailingRevitPlan(spec);

            Assert.True(RailingPatternHelper.IsRealizablePlan(plan, out var reason), reason);
            Assert.Empty(plan.Pattern);
            Assert.Null(plan.StartPost);
            Assert.Null(plan.CornerPost);
            Assert.Null(plan.EndPost);

            var rail = Assert.Single(plan.Rails);
            Assert.True(rail.IsSynthesizedPanel);
            Assert.False(rail.IsCircle);
            Assert.Equal("Panel", rail.Name);
            Assert.Equal(16.0, rail.WidthMm, 3);
            // Panel height = 1100 - 80 = 1020 mm; center = 80 + 1020 / 2 = 590 mm
            Assert.Equal(1020.0, rail.DepthMm, 3);
            Assert.Equal(590.0, rail.CenterHeightMm, 3);
            Assert.Equal(1100.0, rail.TopHeightMm, 3);
            Assert.Equal(10.0, rail.OffsetMm, 3);
            Assert.Equal("Mat_GlassClear", rail.Material);
            Assert.Empty(plan.Simplifications);
        }

        [Fact]
        public void GlassPanelWithTopCapRailAndNoPosts_SynthesizesContinuousGlassUnderTopRail()
        {
            var raw = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["height_mm"] = 1150.0,
                ["rails"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Top Cap",
                        ["width_mm"] = 60.0,
                        ["depth_mm"] = 50.0,
                        ["height_mm"] = 1150.0,
                        ["material"] = "Mat_DarkMetal"
                    }
                },
                ["posts"] = new List<object>(),
                ["panel"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["thickness_mm"] = 14.0,
                    ["bottom_mm"] = 50.0,
                    ["top_rail"] = "Top Cap",
                    ["top_gap_mm"] = 10.0,
                    ["material"] = "Mat_GlassClear"
                }
            };

            Assert.True(BimBuilder.TryParseRailingSpec(raw, out var spec));
            var plan = BimBuilder.BuildRailingRevitPlan(spec);

            Assert.True(RailingPatternHelper.IsRealizablePlan(plan, out _));
            Assert.Equal(2, plan.Rails.Count);
            Assert.Equal("Top Cap", plan.Rails[0].Name);
            Assert.Equal("Mat_DarkMetal", plan.Rails[0].Material);

            var glassRail = plan.Rails[1];
            Assert.True(glassRail.IsSynthesizedPanel);
            Assert.Equal(14.0, glassRail.WidthMm, 3);
            // Underside of Top Cap = 1150 - 50 = 1100; minus top_gap 10 = 1090; bottom = 50 => height = 1040, center = 570
            Assert.Equal(1040.0, glassRail.DepthMm, 3);
            Assert.Equal(570.0, glassRail.CenterHeightMm, 3);
            Assert.Equal("Mat_GlassClear", glassRail.Material);
        }

        [Fact]
        public void EmptyOrUnrealizableRailingType_EmitsPreflightUnsupportedWarning()
        {
            var ir = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["system_types"] = new List<object>
                {
                    // Completely empty spec
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["kind"] = "railing",
                        ["name"] = "Railing_Empty",
                        ["railing"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    },
                    // Panel whose bottom exceeds railing height -> 0 rails, 0 balusters
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["kind"] = "railing",
                        ["name"] = "Railing_ZeroHeightPanel",
                        ["railing"] = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["height_mm"] = 1000.0,
                            ["rails"] = new List<object>(),
                            ["posts"] = new List<object>(),
                            ["panel"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["thickness_mm"] = 12.0,
                                ["bottom_mm"] = 1050.0,
                                ["material"] = "Mat_GlassClear"
                            }
                        }
                    },
                    // Valid glass-only railing must NOT emit an unsupported warning
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["kind"] = "railing",
                        ["name"] = "Railing_Glass_Parapet",
                        ["railing"] = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["height_mm"] = 1100.0,
                            ["rails"] = new List<object>(),
                            ["posts"] = new List<object>(),
                            ["panel"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["thickness_mm"] = 15.0,
                                ["bottom_mm"] = 0.0,
                                ["material"] = "Mat_GlassClear"
                            }
                        }
                    }
                },
                ["elements"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["sync_key"] = "railing/inline_empty",
                        ["kind"] = "railing",
                        ["railing_type"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    }
                }
            };

            var warnings = new List<Dictionary<string, object>>();
            var unsupported = RailingPatternHelper.CollectUnsupportedRailingTypeWarnings(ir, warnings);

            Assert.Contains("Railing_Empty", unsupported);
            Assert.Contains("Railing_ZeroHeightPanel", unsupported);
            Assert.DoesNotContain("Railing_Glass_Parapet", unsupported);

            Assert.Equal(3, warnings.Count);
            Assert.All(warnings, w => Assert.Equal(RailingPatternHelper.RailingTypeUnsupportedCode, w["code"]));
            Assert.Contains(warnings, w => (string)w["sync_key"] == "Railing_Empty");
            Assert.Contains(warnings, w => (string)w["sync_key"] == "Railing_ZeroHeightPanel");
            Assert.Contains(warnings, w => (string)w["sync_key"] == "railing/inline_empty");
        }

        [Fact]
        public void MultiGroupBalusterPattern_TransfersAllPostAndBalusterGroupsWithDistinctRailRefs()
        {
            // Full-height posts (1200 mm) + lower infill bars (Host..Mid Rail, 150 mm) + upper infill bars (Mid Rail..Top Rail, 300 mm)
            var raw = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["height_mm"] = 1100.0,
                ["rails"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Top Rail",
                        ["width_mm"] = 50.0,
                        ["depth_mm"] = 40.0,
                        ["height_mm"] = 1100.0,
                        ["material"] = "Mat_DarkMetal"
                    },
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Mid Rail",
                        ["width_mm"] = 30.0,
                        ["depth_mm"] = 20.0,
                        ["height_mm"] = 600.0,
                        ["material"] = "Mat_DarkMetal"
                    },
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Bottom Rail",
                        ["width_mm"] = 30.0,
                        ["depth_mm"] = 20.0,
                        ["height_mm"] = 100.0,
                        ["material"] = "Mat_DarkMetal"
                    }
                },
                ["posts"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Main Post",
                        ["kind"] = "post",
                        ["width_mm"] = 50.0,
                        ["depth_mm"] = 50.0,
                        ["spacing_mm"] = 1200.0,
                        ["top_rail"] = "Top Rail",
                        ["material"] = "Mat_DarkMetal"
                    },
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Lower Bar",
                        ["kind"] = "baluster",
                        ["width_mm"] = 16.0,
                        ["depth_mm"] = 16.0,
                        ["spacing_mm"] = 150.0,
                        ["bottom_rail"] = "Bottom Rail",
                        ["top_rail"] = "Mid Rail",
                        ["material"] = "Mat_DarkMetal"
                    },
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Upper Bar",
                        ["kind"] = "baluster",
                        ["shape"] = "circle",
                        ["width_mm"] = 12.0,
                        ["spacing_mm"] = 300.0,
                        ["bottom_rail"] = "Mid Rail",
                        ["top_rail"] = "Top Rail",
                        ["material"] = "Mat_Accent"
                    }
                }
            };

            Assert.True(BimBuilder.TryParseRailingSpec(raw, out var spec));
            var plan = BimBuilder.BuildRailingRevitPlan(spec);

            Assert.Empty(plan.Simplifications);
            Assert.NotNull(plan.StartPost);

            // Cycle length = 1200 mm:
            // Lower Bar at 150, 300, 450, 600, 750, 900, 1050 (7 entries)
            // Upper Bar at 300, 600, 900 (3 entries, co-located with Lower Bar at 0 mm delta because vertical spans don't overlap)
            // Main Post at 1200 (1 entry; overlaps both Lower and Upper Bar vertically so replaces them at 1200)
            Assert.Equal(11, plan.Pattern.Count);
            Assert.Equal(0.0, plan.PatternEndSpaceMm, 3);
            Assert.Equal(1200.0, plan.Pattern.Sum(e => e.DistanceMm), 3);

            var lowerEntries = plan.Pattern.Where(e => e.Name.StartsWith("Lower Bar", StringComparison.Ordinal)).ToList();
            var upperEntries = plan.Pattern.Where(e => e.Name.StartsWith("Upper Bar", StringComparison.Ordinal)).ToList();
            var postEntries = plan.Pattern.Where(e => e.IsPost).ToList();

            Assert.Equal(7, lowerEntries.Count);
            Assert.Equal(3, upperEntries.Count);
            Assert.Single(postEntries);

            Assert.All(lowerEntries, e =>
            {
                Assert.Equal("Bottom Rail", e.BaseRef);
                Assert.Equal("Mid Rail", e.TopRef);
                Assert.Equal("Mat_DarkMetal", e.Material);
            });
            Assert.All(upperEntries, e =>
            {
                Assert.Equal("Mid Rail", e.BaseRef);
                Assert.Equal("Top Rail", e.TopRef);
                Assert.Equal("Mat_Accent", e.Material);
                Assert.Equal(0.0, e.DistanceMm, 3);
            });
            Assert.Null(postEntries[0].BaseRef);
            Assert.Equal("Top Rail", postEntries[0].TopRef);
        }

        [Fact]
        public void MultiGroupBalusterPattern_SeparatesEndPostGroupFromIntermediatePostGroup()
        {
            var raw = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["height_mm"] = 1000.0,
                ["rails"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Top Rail",
                        ["width_mm"] = 50.0,
                        ["depth_mm"] = 40.0,
                        ["height_mm"] = 1000.0
                    }
                },
                ["posts"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "End Post",
                        ["kind"] = "post",
                        ["width_mm"] = 60.0,
                        ["depth_mm"] = 60.0,
                        ["spacing_mm"] = 0.0,
                        ["top_rail"] = "Top Rail"
                    },
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Mid Post",
                        ["kind"] = "post",
                        ["width_mm"] = 40.0,
                        ["depth_mm"] = 40.0,
                        ["spacing_mm"] = 1000.0,
                        ["skip_ends"] = true,
                        ["top_rail"] = "Top Rail"
                    },
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Infill",
                        ["kind"] = "baluster",
                        ["width_mm"] = 16.0,
                        ["depth_mm"] = 16.0,
                        ["spacing_mm"] = 250.0,
                        ["top_rail"] = "Top Rail"
                    }
                }
            };

            Assert.True(BimBuilder.TryParseRailingSpec(raw, out var spec));
            var plan = BimBuilder.BuildRailingRevitPlan(spec);

            Assert.NotNull(plan.StartPost);
            Assert.Equal("End Post", plan.StartPost.Name);
            Assert.Equal(60.0, plan.StartPost.WidthMm, 3);

            // Pattern has 3 Infill balusters + 1 Mid Post (4 entries, 250 mm each)
            Assert.Equal(4, plan.Pattern.Count);
            Assert.Equal(3, plan.Pattern.Count(e => !e.IsPost));
            Assert.Equal(1, plan.Pattern.Count(e => e.IsPost && e.Name == "Mid Post"));
            Assert.Empty(plan.Simplifications);
        }

        [Fact]
        public void PopulateBalusterPattern_AssignsBalusterFamilyIdStrictlyBeforeRailReferencesOnEveryDuplicatedSlot()
        {
            var entries = new List<(BimBuilder.RailingRevitBalusterEntry Entry, long FamilySymbolId)>
            {
                (new BimBuilder.RailingRevitBalusterEntry
                {
                    Name = "Lower Bar 1",
                    WidthMm = 16.0,
                    DepthMm = 16.0,
                    DistanceMm = 150.0,
                    BaseRef = "Bottom Rail",
                    BaseOffsetMm = 10.0,
                    TopRef = "Mid Rail",
                    TopOffsetMm = -10.0,
                    OffsetMm = 0.0
                }, 1001L),
                (new BimBuilder.RailingRevitBalusterEntry
                {
                    Name = "Upper Bar 1",
                    WidthMm = 12.0,
                    DepthMm = 12.0,
                    DistanceMm = 0.0,
                    BaseRef = "Mid Rail",
                    BaseOffsetMm = 10.0,
                    TopRef = "Top Rail",
                    TopOffsetMm = -20.0,
                    OffsetMm = 5.0
                }, 1002L),
                (new BimBuilder.RailingRevitBalusterEntry
                {
                    Name = "Main Post",
                    IsPost = true,
                    WidthMm = 50.0,
                    DepthMm = 50.0,
                    DistanceMm = 150.0,
                    BaseRef = null,
                    BaseOffsetMm = 0.0,
                    TopRef = "Top Rail",
                    TopOffsetMm = -20.0,
                    OffsetMm = 0.0
                }, 1003L)
            };

            var actualRailNames = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
            {
                ["Bottom Rail"] = "Bottom Rail",
                ["Mid Rail"] = "Mid Rail",
                ["Top Rail"] = "Top Rail"
            };
            var fakePattern = new FakeRevit2024BalusterPattern();
            var issues = new List<string>();

            RailingPatternHelper.PopulateBalusterPattern(fakePattern, entries, actualRailNames, HostRef, issues);

            Assert.Empty(issues);
            Assert.Equal(3, fakePattern.Slots.Count);
            // Reverse-fill duplicates strictly from row 0 (never writing directly to rows > 0).
            Assert.Equal(new[] { 0, 0 }, fakePattern.DuplicatedIndices);
            Assert.All(fakePattern.Slots, s =>
            {
                Assert.Empty(s.OrderingViolations);
                Assert.Equal(0, s.DirectWritesOnNonZeroRow);
            });

            // Row 0 received 3 complete write cycles (entry 2, entry 1, entry 0), each assigning BalusterFamilyId FIRST.
            var row0 = fakePattern.Slots[0];
            Assert.Equal(3, row0.WriteCycles.Count);
            foreach (var cycle in row0.WriteCycles)
            {
                int famIdx = cycle.IndexOf("BalusterFamilyId");
                int baseIdx = cycle.IndexOf("BaseReferenceName");
                int topIdx = cycle.IndexOf("TopReferenceName");
                Assert.Equal(0, famIdx);
                Assert.True(famIdx < baseIdx, "BalusterFamilyId must be assigned before BaseReferenceName");
                Assert.True(famIdx < topIdx, "BalusterFamilyId must be assigned before TopReferenceName");
            }

            // Verify every slot retained its exact family ID and supporting rail references (not reset to Host).
            Assert.Equal(1001L, fakePattern.Slots[0].BalusterFamilyId);
            Assert.Equal("Bottom Rail", fakePattern.Slots[0].BaseReferenceName);
            Assert.Equal("Mid Rail", fakePattern.Slots[0].TopReferenceName);
            Assert.Equal(150.0 / 304.8, fakePattern.Slots[0].DistanceFromPreviousFeet, 6);

            Assert.Equal(1002L, fakePattern.Slots[1].BalusterFamilyId);
            Assert.Equal("Mid Rail", fakePattern.Slots[1].BaseReferenceName);
            Assert.Equal("Top Rail", fakePattern.Slots[1].TopReferenceName);
            Assert.Equal(0.0, fakePattern.Slots[1].DistanceFromPreviousFeet, 6);

            Assert.Equal(1003L, fakePattern.Slots[2].BalusterFamilyId);
            Assert.Equal(HostRef, fakePattern.Slots[2].BaseReferenceName);
            Assert.Equal("Top Rail", fakePattern.Slots[2].TopReferenceName);
            Assert.Equal(150.0 / 304.8, fakePattern.Slots[2].DistanceFromPreviousFeet, 6);
        }

        [Fact]
        public void MultiGroupBalusterPattern_StaggeredSubMillimeterStationsOver17Entries_SortsDeterministicallyWithoutException()
        {
            // >= 17 raw stations (triggers .NET IntroSort) with ~0.6 mm staggered shifts across 3 overlapping groups:
            // Post (idx 0) at k*100 + 1.2, Baluster A (idx 1) at k*100 + 0.6, Baluster B (idx 2) at k*100 + 0.0.
            // A non-transitive comparator would cycle on (100.0, 100.6, 101.2); strict weak ordering + clustering must not throw.
            var raw = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["height_mm"] = 1100.0,
                ["rails"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Top Rail",
                        ["width_mm"] = 50.0,
                        ["depth_mm"] = 40.0,
                        ["height_mm"] = 1100.0
                    }
                },
                ["posts"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Post",
                        ["kind"] = "post",
                        ["width_mm"] = 40.0,
                        ["depth_mm"] = 40.0,
                        ["spacing_mm"] = 100.0,
                        ["shift_mm"] = 1.2,
                        ["top_rail"] = "Top Rail"
                    },
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Baluster A",
                        ["kind"] = "baluster",
                        ["width_mm"] = 16.0,
                        ["depth_mm"] = 16.0,
                        ["spacing_mm"] = 100.0,
                        ["shift_mm"] = 0.6,
                        ["top_rail"] = "Top Rail"
                    },
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Baluster B",
                        ["kind"] = "baluster",
                        ["width_mm"] = 16.0,
                        ["depth_mm"] = 16.0,
                        ["spacing_mm"] = 100.0,
                        ["shift_mm"] = 0.0,
                        ["top_rail"] = "Top Rail"
                    },
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = "Long Post",
                        ["kind"] = "post",
                        ["width_mm"] = 50.0,
                        ["depth_mm"] = 50.0,
                        ["spacing_mm"] = 800.0,
                        ["shift_mm"] = 1.2,
                        ["top_rail"] = "Top Rail"
                    }
                }
            };

            Assert.True(BimBuilder.TryParseRailingSpec(raw, out var spec));
            // 8*3 + 1 = 25 raw stations (> 17 IntroSort threshold) with staggered 0.6 mm clusters every 100 mm.
            var plan = BimBuilder.BuildRailingRevitPlan(spec);

            Assert.NotEmpty(plan.Pattern);
            Assert.True(plan.Pattern.All(e => e.DistanceMm >= 0.0));
            // Total pattern cycle length (distances + end space) must equal 800 mm.
            Assert.Equal(800.0, plan.Pattern.Sum(e => e.DistanceMm) + plan.PatternEndSpaceMm, 2);
            // Posts win over overlapping Baluster A within 0.6 mm at each 100 mm cluster.
            Assert.DoesNotContain(plan.Pattern, e => e.Name.StartsWith("Baluster A", StringComparison.Ordinal));
            Assert.Contains(plan.Pattern, e => e.IsPost);
        }
    }
}
