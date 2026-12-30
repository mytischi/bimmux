using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public class BaselineDiffAndMonitoredLevelsTests
    {
        private static Dictionary<string, object> MakeWall(
            string syncKey,
            string level,
            string typeName,
            double x0,
            double y0,
            double x1,
            double y1,
            double height = 3000.0,
            double baseOffset = 0.0,
            string topLevel = null,
            double topOffset = 0.0,
            string uniqueId = null,
            long? elementId = null,
            string workset = null,
            Dictionary<string, object> parameters = null,
            Dictionary<string, object> curtain = null)
        {
            var el = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = syncKey,
                ["kind"] = "wall",
                ["level"] = level,
                ["type_name"] = typeName,
                ["height"] = height,
                ["base_offset"] = baseOffset,
                ["curve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "line",
                    ["start"] = new List<object> { x0, y0, 0.0 },
                    ["end"] = new List<object> { x1, y1, 0.0 }
                }
            };
            if (!string.IsNullOrEmpty(topLevel))
            {
                el["top_level"] = topLevel;
                el["top_offset"] = topOffset;
            }
            if (!string.IsNullOrEmpty(uniqueId) || elementId.HasValue || !string.IsNullOrEmpty(workset))
            {
                var revit = new Dictionary<string, object>(StringComparer.Ordinal);
                if (!string.IsNullOrEmpty(uniqueId)) revit["unique_id"] = uniqueId;
                if (elementId.HasValue) revit["element_id"] = elementId.Value;
                if (!string.IsNullOrEmpty(workset)) revit["workset"] = workset;
                el["revit"] = revit;
            }
            if (parameters != null)
                el["parameters"] = parameters;
            if (curtain != null)
                el["curtain"] = curtain;
            return el;
        }

        [Fact]
        public void ComputeDiff_MatchesByPriorityOrder_UniqueId_ElementId_SyncKey_ThenSpatialType()
        {
            var baseline = new List<Dictionary<string, object>>
            {
                MakeWall("revit/wall/101", "Level 1", "Wall_A", 0, 0, 5000, 0, uniqueId: "uid-101", elementId: 101),
                MakeWall("revit/wall/102", "Level 1", "Wall_A", 0, 4000, 5000, 4000, elementId: 102),
                MakeWall("wall/exact_key", "Level 1", "Wall_A", 0, 8000, 5000, 8000, uniqueId: "uid-103", elementId: 103),
                MakeWall("revit/wall/104", "Level 1", "Wall_B", 0, 12000, 6000, 12000, uniqueId: "uid-104", elementId: 104)
            };

            // Incoming 0: matches baseline[0] via extensions.revit_unique_id even with new sync_key and moved curve
            var incByUid = MakeWall("new/wall_0", "Level 1", "Wall_A", 100, 0, 5100, 0);
            incByUid["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["revit_unique_id"] = "uid-101"
            };

            // Incoming 1: matches baseline[1] via extensions.revit_element_id
            var incByElId = MakeWall("new/wall_1", "Level 1", "Wall_A", 0, 4000, 5000, 4000);
            incByElId["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["revit_element_id"] = 102L
            };

            // Incoming 2: matches baseline[2] via exact sync_key
            var incByKey = MakeWall("wall/exact_key", "Level 1", "Wall_A", 0, 8000, 5000, 8000);

            // Incoming 3: matches baseline[3] via spatial + semantic signature (within 10mm, reversed endpoints, different sync_key)
            var incBySpatial = MakeWall("bimcraft/wall_spatial", "Level 1", "Wall_B", 6004, 12002, 2, 11998);

            // Incoming 4: different type at same coords as an unmatched spot -> added (not spatially matched)
            var incAdded = MakeWall("bimcraft/wall_new", "Level 1", "Wall_C", 0, 20000, 3000, 20000);

            var diff = BaselineDiffHelper.ComputeDiff(
                new List<Dictionary<string, object>> { incByUid, incByElId, incByKey, incBySpatial, incAdded },
                baseline);

            Assert.Equal(BaselineDiffHelper.MatchUniqueId, diff.ByIncomingIndex[0].MatchedBy);
            Assert.Equal(BaselineDiffHelper.StatusChanged, diff.ByIncomingIndex[0].Status);
            Assert.Contains("curve", diff.ByIncomingIndex[0].ChangedFields);
            Assert.Equal("uid-101", BaselineDiffHelper.ExtractUniqueId(diff.ByIncomingIndex[0].ProtectedElement));
            Assert.Equal(101L, BaselineDiffHelper.ExtractElementId(diff.ByIncomingIndex[0].ProtectedElement));

            Assert.Equal(BaselineDiffHelper.MatchElementId, diff.ByIncomingIndex[1].MatchedBy);
            Assert.Equal(BaselineDiffHelper.StatusUnchanged, diff.ByIncomingIndex[1].Status);

            Assert.Equal(BaselineDiffHelper.MatchSyncKey, diff.ByIncomingIndex[2].MatchedBy);
            Assert.Equal(BaselineDiffHelper.StatusUnchanged, diff.ByIncomingIndex[2].Status);

            Assert.Equal(BaselineDiffHelper.MatchSpatialSignature, diff.ByIncomingIndex[3].MatchedBy);
            Assert.Equal(BaselineDiffHelper.StatusChanged, diff.ByIncomingIndex[3].Status);
            Assert.Equal("uid-104", BaselineDiffHelper.ExtractUniqueId(diff.ByIncomingIndex[3].ProtectedElement));

            Assert.Equal(BaselineDiffHelper.StatusAdded, diff.ByIncomingIndex[4].Status);
            Assert.Null(diff.ByIncomingIndex[4].MatchedBy);
            Assert.Empty(diff.Removed);
        }

        [Fact]
        public void ComputeDiff_UnchangedElementIsSkipped_EvenWhenIncomingOmitsBaselineMetadata()
        {
            var baseline = new List<Dictionary<string, object>>
            {
                MakeWall(
                    "wall/W1",
                    "Level 1",
                    "CW_Standard",
                    0, 0, 4000, 0,
                    height: 3200.0,
                    uniqueId: "uid-cw-1",
                    elementId: 501,
                    workset: "Facade",
                    parameters: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["Mark"] = "CW-01",
                        ["Comments"] = "Keep native comment"
                    },
                    curtain: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["columns"] = new List<object> { 2000.0, 2000.0 },
                        ["rows"] = new List<object> { 3200.0 },
                        ["panels"] = new List<object>
                        {
                            new Dictionary<string, object>(StringComparer.Ordinal) { ["column"] = 0, ["row"] = 0, ["type"] = "Spandrel_A" }
                        },
                        ["mullion_types"] = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["v0"] = "Custom_50x150"
                        }
                    })
            };

            // Incoming omits parameters, workset, curtain.panels, curtain.mullion_types, and has 0.2 mm rounding drift
            var incoming = new List<Dictionary<string, object>>
            {
                MakeWall(
                    "wall/W1",
                    "Level 1",
                    "CW_Standard",
                    0.1, 0.0, 4000.2, 0.0,
                    height: 3200.0,
                    curtain: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["columns"] = new List<object> { 2000.0, 2000.0 },
                        ["rows"] = new List<object> { 3200.0 }
                    })
            };

            var diff = BaselineDiffHelper.ComputeDiff(incoming, baseline);

            Assert.Single(diff.Unchanged);
            Assert.Empty(diff.Changed);
            Assert.Empty(diff.Added);
            Assert.Empty(diff.Removed);

            var entry = diff.Unchanged[0];
            Assert.Equal(BaselineDiffHelper.StatusUnchanged, entry.Status);
            Assert.Null(entry.ProtectedElement);
            Assert.Contains("workset", entry.ProtectedFields);
            Assert.Contains("parameters", entry.ProtectedFields);
            Assert.Contains("curtain.panels", entry.ProtectedFields);
            Assert.Contains("curtain.mullion_types", entry.ProtectedFields);
        }

        [Fact]
        public void ComputeDiff_ChangedFieldOnlyUpdate_PreservesOmittedPanelsMullionsParametersAndWorkset()
        {
            var baseline = new List<Dictionary<string, object>>
            {
                MakeWall(
                    "cw/facade_01",
                    "Level 1",
                    "CW_Standard",
                    0, 0, 4000, 0,
                    height: 3000.0,
                    uniqueId: "uid-cw-01",
                    elementId: 701,
                    workset: "Facade",
                    parameters: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["Mark"] = "CW-01",
                        ["FireRating"] = "EI60"
                    },
                    curtain: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["columns"] = new List<object> { 2000.0, 2000.0 },
                        ["rows"] = new List<object> { 3000.0 },
                        ["panels"] = new List<object>
                        {
                            new Dictionary<string, object>(StringComparer.Ordinal) { ["column"] = 0, ["row"] = 0, ["type"] = "Spandrel_A" }
                        },
                        ["mullion_types"] = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["v0"] = "Custom_50x150"
                        }
                    })
            };

            // Case 1: Only one parameter changed (Mark -> CW-02); omit FireRating, workset, curtain.panels, curtain.mullion_types
            var incomingParamsOnly = new List<Dictionary<string, object>>
            {
                MakeWall(
                    "cw/facade_01",
                    "Level 1",
                    "CW_Standard",
                    0, 0, 4000, 0,
                    height: 3000.0,
                    parameters: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["Mark"] = "CW-02"
                    },
                    curtain: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["columns"] = new List<object> { 2000.0, 2000.0 },
                        ["rows"] = new List<object> { 3000.0 }
                    })
            };

            var diffParams = BaselineDiffHelper.ComputeDiff(incomingParamsOnly, baseline);
            Assert.Single(diffParams.Changed);
            var chParams = diffParams.Changed[0];
            Assert.True(chParams.ParamsOnly);
            Assert.Equal(new[] { "parameters.Mark" }, chParams.ChangedFields);
            Assert.Contains("workset", chParams.ProtectedFields);
            Assert.Contains("parameters.FireRating", chParams.ProtectedFields);
            Assert.Contains("curtain.panels", chParams.ProtectedFields);
            Assert.Contains("curtain.mullion_types", chParams.ProtectedFields);

            // Effective apply element attaches baseline UniqueId & ElementId, omits unchanged workset, and keeps ONLY Mark
            var protParamsEl = chParams.ProtectedElement;
            Assert.Equal("uid-cw-01", BaselineDiffHelper.ExtractUniqueId(protParamsEl));
            Assert.Equal(701L, BaselineDiffHelper.ExtractElementId(protParamsEl));
            Assert.Null(BaselineDiffHelper.ExtractWorkset(protParamsEl));
            var effParams = JsonCodec.GetObject(protParamsEl, "parameters");
            Assert.Single(effParams);
            Assert.Equal("CW-02", effParams["Mark"]);

            // Case 2: Geometry changed (height 3000 -> 3500) + incoming is marked lossy for curtain_mullion_override
            // and omits curtain.panels -> protected baseline panels & mullion_types are preserved on ProtectedElement!
            var incomingLossyGeom = new List<Dictionary<string, object>>
            {
                MakeWall(
                    "cw/facade_01",
                    "Level 1",
                    "CW_Standard",
                    0, 0, 4000, 0,
                    height: 3500.0,
                    curtain: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["columns"] = new List<object> { 2000.0, 2000.0 },
                        ["rows"] = new List<object> { 3500.0 },
                        ["mullion_types"] = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["v0"] = "Simplified_Rect"
                        }
                    })
            };
            incomingLossyGeom[0]["lossy"] = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["reasons"] = new List<object> { "curtain_mullion_override" }
            };

            var diffGeom = BaselineDiffHelper.ComputeDiff(incomingLossyGeom, baseline);
            Assert.Single(diffGeom.Changed);
            var chGeom = diffGeom.Changed[0];
            Assert.False(chGeom.ParamsOnly);
            Assert.Contains("height", chGeom.ChangedFields);
            Assert.Contains("curtain.rows", chGeom.ChangedFields);
            Assert.DoesNotContain("curtain.mullion_types", chGeom.ChangedFields);
            Assert.Contains("curtain.mullion_types", chGeom.ProtectedFields);
            Assert.Contains("curtain.panels", chGeom.ProtectedFields);

            var effCurtain = JsonCodec.GetObject(chGeom.ProtectedElement, "curtain");
            Assert.NotNull(effCurtain);
            Assert.True(effCurtain.ContainsKey("panels"));
            var effMullionTypes = JsonCodec.GetObject(effCurtain, "mullion_types");
            Assert.Equal("Custom_50x150", effMullionTypes["v0"]);
            Assert.False(chGeom.ProtectedElement.ContainsKey("parameters"));
        }

        [Fact]
        public void ComputeDiff_RemovedElementsNeverDeletedWithoutExplicitDeleteKeys()
        {
            var baseline = new List<Dictionary<string, object>>
            {
                MakeWall("wall/keep", "Level 1", "Wall_A", 0, 0, 4000, 0, uniqueId: "uid-keep", elementId: 201),
                MakeWall("wall/remove_by_key", "Level 1", "Wall_A", 0, 3000, 4000, 3000, uniqueId: "uid-rem-1", elementId: 202),
                MakeWall("wall/remove_by_uid", "Level 1", "Wall_A", 0, 6000, 4000, 6000, uniqueId: "uid-rem-2", elementId: 203),
                MakeWall("wall/remove_unlisted", "Level 1", "Wall_A", 0, 9000, 4000, 9000, uniqueId: "uid-rem-3", elementId: 204)
            };

            var incoming = new List<Dictionary<string, object>>
            {
                MakeWall("wall/keep", "Level 1", "Wall_A", 0, 0, 4000, 0)
            };

            // 1. No --delete-keys -> 3 removed reported, 0 authorized for delete
            var diffDefault = BaselineDiffHelper.ComputeDiff(incoming, baseline);
            Assert.Single(diffDefault.Unchanged);
            Assert.Equal(3, diffDefault.Removed.Count);
            Assert.Equal(0, diffDefault.ExplicitDeleteCount);
            Assert.All(diffDefault.Removed, r => Assert.False(r.WillDelete));

            // 2. Explicit --delete-keys (supports CSV + repeatable, sync_key + unique_id, warns on still-present & missing)
            var diffDelete = BaselineDiffHelper.ComputeDiff(
                incoming,
                baseline,
                explicitDeleteKeys: new[] { "wall/remove_by_key,uid-rem-2", "wall/keep", "wall/does_not_exist" });

            Assert.Equal(3, diffDelete.Removed.Count);
            Assert.Equal(2, diffDelete.ExplicitDeleteCount);
            Assert.True(diffDelete.Removed.Single(r => r.SyncKey == "wall/remove_by_key").WillDelete);
            Assert.True(diffDelete.Removed.Single(r => r.UniqueId == "uid-rem-2").WillDelete);
            Assert.False(diffDelete.Removed.Single(r => r.SyncKey == "wall/remove_unlisted").WillDelete);

            Assert.Contains(diffDelete.Warnings, w =>
                string.Equals(JsonCodec.GetString(w, "code"), BaselineDiffHelper.CodeDeleteKeyNotRemoved, StringComparison.Ordinal) &&
                string.Equals(JsonCodec.GetString(w, "sync_key"), "wall/keep", StringComparison.Ordinal));
            Assert.Contains(diffDelete.Warnings, w =>
                string.Equals(JsonCodec.GetString(w, "code"), BaselineDiffHelper.CodeDeleteKeyNotFound, StringComparison.Ordinal) &&
                string.Equals(JsonCodec.GetString(w, "sync_key"), "wall/does_not_exist", StringComparison.Ordinal));
        }

        [Fact]
        public void MonitoredLevelProtection_FlagsMonitoredLevelsOverHalfMillimeterAndBuildsStructuredWarning()
        {
            // Monitored via IsMonitoringLinkElement()
            Assert.True(BaselineDiffHelper.ShouldProtectMonitoredLevelElevation(true, 0, 1.0));
            Assert.True(BaselineDiffHelper.ShouldProtectMonitoredLevelElevation(true, 0, -150.0));

            // Belt-and-suspenders: GetMonitoredLinkElementIds().Count > 0
            Assert.True(BaselineDiffHelper.ShouldProtectMonitoredLevelElevation(false, 1, 0.6));

            // Within 0.5 mm tolerance -> no conflict
            Assert.False(BaselineDiffHelper.ShouldProtectMonitoredLevelElevation(true, 1, 0.4));
            Assert.False(BaselineDiffHelper.ShouldProtectMonitoredLevelElevation(true, 1, -0.5));

            // Unmonitored level -> not protected by Copy/Monitor guard
            Assert.False(BaselineDiffHelper.ShouldProtectMonitoredLevelElevation(false, 0, 200.0));

            var warn = BaselineDiffHelper.BuildMonitoredLevelProtectedWarning(
                "level/L2",
                "Level 2",
                9001,
                irElevationMm: 3000.0,
                revitElevationMm: 3200.0,
                monitoredLinkIds: new List<long> { 444 });

            Assert.Equal(BaselineDiffHelper.CodeMonitoredLevelProtected, warn["code"]);
            Assert.Equal("Level 2", warn["level_name"]);
            Assert.Equal(3000.0, warn["ir_elevation_mm"]);
            Assert.Equal(3200.0, warn["revit_elevation_mm"]);
            Assert.Equal(-200.0, warn["delta_z_mm"]);
            Assert.Contains("--keep-existing-levels", Convert.ToString(warn["hint"]), StringComparison.Ordinal);
        }

        [Fact]
        public void KeepExistingLevels_CompensatesDeltasAcrossWallsSlabsCeilingsRoofsColumnsAndWindows()
        {
            // Existing Revit levels: Level 1 = 0 mm (monitored), Level 2 = 3200 mm (unmonitored)
            // Incoming IR levels:    Level 1 = 150 mm (+150 mm delta), Level 2 = 3000 mm (-200 mm delta)
            var elements = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "level/L1", ["kind"] = "level", ["name"] = "Level 1", ["elevation"] = 150.0 },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "level/L2", ["kind"] = "level", ["name"] = "Level 2", ["elevation"] = 3000.0 },
                MakeWall("wall/W1", "Level 1", "Wall_A", 0, 0, 5000, 0, baseOffset: 50.0, topLevel: "Level 2", topOffset: 0.0),
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "floor/F1",
                    ["kind"] = "floor",
                    ["level"] = "Level 1",
                    ["offset"] = 0.0
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "ceiling/C1",
                    ["kind"] = "ceiling",
                    ["level"] = "Level 1"
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "roof/R1",
                    ["kind"] = "roof",
                    ["level"] = "Level 2",
                    ["offset"] = 100.0
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "col/K1",
                    ["kind"] = "column",
                    ["level"] = "Level 1",
                    ["base_offset"] = 0.0,
                    ["top_level"] = "Level 2",
                    ["top_offset"] = -50.0
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "win/Win1",
                    ["kind"] = "family_instance",
                    ["host_sync_key"] = "wall/W1",
                    ["level"] = "Level 1",
                    ["sill_height"] = 900.0
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "door/CW_Door1",
                    ["kind"] = "family_instance",
                    ["host_sync_key"] = "wall/W1",
                    ["level"] = "Level 1",
                    ["cell"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["column"] = 0, ["row"] = 0 }
                }
            };

            var revitElevByName = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase)
            {
                ["Level 1"] = 0.0,
                ["Level 2"] = 3200.0
            };
            var monitoredByName = new Dictionary<string, bool>(StringComparer.OrdinalIgnoreCase)
            {
                ["Level 1"] = true,
                ["Level 2"] = false
            };

            var deltas = BaselineDiffHelper.ComputeLevelDeltasMm(
                elements,
                revitElevByName,
                revitElevMmBySyncKey: null,
                monitoredByName: monitoredByName,
                docUnitsToMm: 1.0,
                originZMm: 0.0,
                out var deltaInfos);

            Assert.Equal(150.0, deltas["Level 1"]);
            Assert.Equal(-200.0, deltas["Level 2"]);
            Assert.Equal(2, deltaInfos.Count);
            Assert.True(deltaInfos.Single(d => d.LevelName == "Level 1").IsMonitored);

            var comp = BaselineDiffHelper.CompensateLevelDeltas(elements, deltas, docUnitsToMm: 1.0, existingDeltaInfos: deltaInfos);

            // 6 compensated elements: wall, floor, ceiling, roof, column, window (curtain cell door excluded)
            Assert.Equal(6, comp.CompensatedElementCount);

            // Verify caller input was NOT mutated
            Assert.Equal(50.0, Convert.ToDouble(elements[2]["base_offset"]));

            // Wall: world base Z = 0 + (50 + 150) = 200 == 150 + 50; world top Z = 3200 + (0 - 200) = 3000 == 3000 + 0
            var wall = comp.CompensatedElements[2];
            Assert.Equal(200.0, Convert.ToDouble(wall["base_offset"]), 3);
            Assert.Equal(-200.0, Convert.ToDouble(wall["top_offset"]), 3);

            // Floor: world Z = 0 + 150 = 150
            Assert.Equal(150.0, Convert.ToDouble(comp.CompensatedElements[3]["offset"]), 3);

            // Ceiling (omitted offset defaulted to 2700 mm): 2700 + 150 = 2850 mm
            Assert.Equal(2850.0, Convert.ToDouble(comp.CompensatedElements[4]["offset"]), 3);

            // Roof: world Z = 3200 + (100 - 200) = 3100 == 3000 + 100
            Assert.Equal(-100.0, Convert.ToDouble(comp.CompensatedElements[5]["offset"]), 3);

            // Column: base_offset = 0 + 150 = 150; top_offset = -50 - 200 = -250 -> world top = 3200 - 250 = 2950 == 3000 - 50
            var col = comp.CompensatedElements[6];
            Assert.Equal(150.0, Convert.ToDouble(col["base_offset"]), 3);
            Assert.Equal(-250.0, Convert.ToDouble(col["top_offset"]), 3);

            // Hosted window: sill_height = 900 + 150 = 1050 -> world sill = 0 + 1050 = 1050 == 150 + 900
            Assert.Equal(1050.0, Convert.ToDouble(comp.CompensatedElements[7]["sill_height"]), 3);

            // Curtain cell door: no sill_height added
            Assert.False(comp.CompensatedElements[8].ContainsKey("sill_height"));

            // Combined with baseline diff: a baseline wall already at base_offset=200, top_offset=-200 is unchanged!
            var baselineAlreadyCompensated = new List<Dictionary<string, object>>
            {
                MakeWall("wall/W1", "Level 1", "Wall_A", 0, 0, 5000, 0, baseOffset: 200.0, topLevel: "Level 2", topOffset: -200.0, uniqueId: "uid-w1")
            };
            var diffAfterComp = BaselineDiffHelper.ComputeDiff(
                new List<Dictionary<string, object>> { wall },
                baselineAlreadyCompensated);
            Assert.Single(diffAfterComp.Unchanged);
            Assert.Empty(diffAfterComp.Changed);
        }

        [Fact]
        public void KeepExistingLevels_SupportsMeterUnitsInIr()
        {
            var elements = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "floor/F_m",
                    ["kind"] = "floor",
                    ["level"] = "Level 1",
                    ["offset"] = 0.05
                }
            };
            var deltasMm = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase)
            {
                ["Level 1"] = 150.0
            };

            var comp = BaselineDiffHelper.CompensateLevelDeltas(elements, deltasMm, docUnitsToMm: 1000.0);
            Assert.Equal(1, comp.CompensatedElementCount);
            Assert.Equal(0.2, Convert.ToDouble(comp.CompensatedElements[0]["offset"]), 4);
        }

        [Fact]
        public void ComputeDiff_DoesNotCoerceNumericStringsOrApplyMmToleranceToParametersSlopeAndUnitVectors()
        {
            // 1. Numeric-looking strings: room number "1.01" vs "1.02", Mark "01" vs "1", Mark "1.1" vs "1.5", grid name "1.1" vs "1.4"
            var baseline = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "room/R1",
                    ["kind"] = "room",
                    ["level"] = "Level 1",
                    ["number"] = "1.01",
                    ["name"] = "Office",
                    ["parameters"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["Mark"] = "01",
                        ["SubCode"] = "1.1",
                        ["ThermalTransmittance"] = 0.25,
                        ["Area"] = 12.1
                    }
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "grid/G1",
                    ["kind"] = "grid",
                    ["name"] = "1.1",
                    ["curve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["type"] = "line",
                        ["start"] = new List<object> { 0.0, 0.0, 0.0 },
                        ["end"] = new List<object> { 0.0, 10000.0, 0.0 }
                    }
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "ramp/Rm1",
                    ["kind"] = "ramp",
                    ["level"] = "Level 1",
                    ["slope"] = 0.05
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "door/D1",
                    ["kind"] = "family_instance",
                    ["level"] = "Level 1",
                    ["location"] = new List<object> { 1000.0, 0.0, 0.0 },
                    ["facing"] = new List<object> { 1.0, 0.0, 0.0 },
                    ["hand"] = new List<object> { 0.0, 1.0, 0.0 }
                }
            };

            var incoming = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "room/R1",
                    ["kind"] = "room",
                    ["level"] = "Level 1",
                    ["number"] = "1.02",
                    ["name"] = "Office",
                    ["parameters"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["Mark"] = "1",
                        ["SubCode"] = "1.5",
                        ["ThermalTransmittance"] = 0.65,
                        ["Area"] = 12.5
                    }
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "grid/G1",
                    ["kind"] = "grid",
                    ["name"] = "1.4",
                    ["curve"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["type"] = "line",
                        ["start"] = new List<object> { 0.0, 0.0, 0.0 },
                        ["end"] = new List<object> { 0.0, 10000.0, 0.0 }
                    }
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "ramp/Rm1",
                    ["kind"] = "ramp",
                    ["level"] = "Level 1",
                    ["slope"] = 0.25
                },
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "door/D1",
                    ["kind"] = "family_instance",
                    ["level"] = "Level 1",
                    ["location"] = new List<object> { 1000.2, 0.0, 0.0 },
                    ["facing"] = new List<object> { 0.866, 0.5, 0.0 },
                    ["hand"] = new List<object> { -0.5, 0.866, 0.0 }
                }
            };

            var diff = BaselineDiffHelper.ComputeDiff(incoming, baseline);

            Assert.Empty(diff.Unchanged);
            Assert.Equal(4, diff.Changed.Count);

            var roomDiff = diff.Changed.Single(c => c.SyncKey == "room/R1");
            Assert.Contains("number", roomDiff.ChangedFields);
            Assert.Contains("parameters.Mark", roomDiff.ChangedFields);
            Assert.Contains("parameters.SubCode", roomDiff.ChangedFields);
            Assert.Contains("parameters.ThermalTransmittance", roomDiff.ChangedFields);
            Assert.Contains("parameters.Area", roomDiff.ChangedFields);

            var gridDiff = diff.Changed.Single(c => c.SyncKey == "grid/G1");
            Assert.Equal(new[] { "name" }, gridDiff.ChangedFields);

            var rampDiff = diff.Changed.Single(c => c.SyncKey == "ramp/Rm1");
            Assert.Equal(new[] { "slope" }, rampDiff.ChangedFields);

            var doorDiff = diff.Changed.Single(c => c.SyncKey == "door/D1");
            // location moved only 0.2 mm (within 0.5 mm length tolerance), while facing/hand rotated 30 deg -> detected!
            Assert.DoesNotContain("location", doorDiff.ChangedFields);
            Assert.Contains("facing", doorDiff.ChangedFields);
            Assert.Contains("hand", doorDiff.ChangedFields);
        }

        [Fact]
        public void CanRekeyBaselineTrackedElement_AllowsRekeyOnceAndBlocksDoubleClaim()
        {
            var claimed = new HashSet<string>(StringComparer.Ordinal);
            Assert.True(BaselineDiffHelper.CanRekeyBaselineTrackedElement(
                hasDirectSyncKeyMatch: false,
                matchedRecordAlive: true,
                categoryCompatible: true,
                candidateUniqueId: "uid-101",
                claimedUidsThisRun: claimed));

            claimed.Add("uid-101");
            Assert.False(BaselineDiffHelper.CanRekeyBaselineTrackedElement(
                hasDirectSyncKeyMatch: false,
                matchedRecordAlive: true,
                categoryCompatible: true,
                candidateUniqueId: "uid-101",
                claimedUidsThisRun: claimed));

            // Incompatible category or dead element rejected
            Assert.False(BaselineDiffHelper.CanRekeyBaselineTrackedElement(false, false, true, "uid-102", claimed));
            Assert.False(BaselineDiffHelper.CanRekeyBaselineTrackedElement(false, true, false, "uid-102", claimed));
        }

        [Fact]
        public void ComputeDiff_WithKeepExistingLevels_TreatsKeptLevelElevationAsProtectedUnchanged()
        {
            var baseline = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "level/L1",
                    ["kind"] = "level",
                    ["name"] = "Level 1",
                    ["elevation"] = 0.0,
                    ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["unique_id"] = "uid-lvl-1", ["element_id"] = 301L }
                }
            };
            var incoming = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = "level/L1",
                    ["kind"] = "level",
                    ["name"] = "Level 1",
                    ["elevation"] = 150.0
                }
            };

            var diffDefault = BaselineDiffHelper.ComputeDiff(incoming, baseline, keepExistingLevels: false);
            Assert.Single(diffDefault.Changed);
            Assert.Contains("elevation", diffDefault.Changed[0].ChangedFields);

            var diffKept = BaselineDiffHelper.ComputeDiff(incoming, baseline, keepExistingLevels: true);
            Assert.Single(diffKept.Unchanged);
            Assert.Empty(diffKept.Changed);
            Assert.Contains("elevation", diffKept.Unchanged[0].ProtectedFields);
        }

        [Fact]
        public void PruneGuards_SkipExplicitlyHandledDeletedBaselineIdsAndAdoptedNativeKeys()
        {
            var seenKeys = new HashSet<string>(StringComparer.Ordinal) { "wall/removed_explicit" };
            var seenElementIds = new HashSet<long> { 801L };

            // Once an explicit baseline deletion marks its sync_key and element_id handled,
            // neither IsPrunable nor IsPruneSkippedAdoptedNative triggers a duplicate delete or false warning.
            Assert.False(SyncEngine.IsPrunable(
                trackedKey: "wall/removed_explicit",
                trackedSourceId: "src-1",
                sourceId: "src-1",
                seenKeys: seenKeys,
                trackedElementId: 801L,
                protectedElementIds: seenElementIds,
                trackedOriginOwner: ElementTracker.OriginOwnerBimmuxCreated));

            Assert.False(SyncEngine.IsPruneSkippedAdoptedNative(
                trackedKey: "wall/removed_explicit",
                trackedSourceId: "src-1",
                sourceId: "src-1",
                seenKeys: seenKeys,
                trackedElementId: 801L,
                protectedElementIds: seenElementIds,
                trackedOriginOwner: ElementTracker.OriginOwnerAdoptedNative));

            // Even if tracked under an alias key, matching element_id in protectedElementIds blocks both!
            Assert.False(SyncEngine.IsPruneSkippedAdoptedNative(
                trackedKey: "revit/wall/801",
                trackedSourceId: "src-1",
                sourceId: "src-1",
                seenKeys: seenKeys,
                trackedElementId: 801L,
                protectedElementIds: seenElementIds,
                trackedOriginOwner: ElementTracker.OriginOwnerAdoptedNative));
        }
    }
}
