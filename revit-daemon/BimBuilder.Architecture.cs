using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Architecture element builders: levels, grids, walls (curve, profile, curtain),
    /// floors, ceilings, roofs (incl. SketchEditScope in-place updates), toposolids, openings, rooms &amp; areas.
    /// </summary>
    internal static partial class BimBuilder
    {
        /// <summary>
        /// Pure-managed calculation of the <c>Level.Elevation</c> property value required so that
        /// a Revit level lands at internal Z = <paramref name="targetInternalZFt"/> (<c>Level.ProjectElevation</c>),
        /// accounting for non-zero Project Base Point / Survey Point elevation bases.
        /// </summary>
        internal static double ComputeTargetLevelElevationPropertyFt(
            double targetInternalZFt,
            double currentProjectElevationFt,
            double currentElevationPropFt)
        {
            double baseOffsetFt = currentProjectElevationFt - currentElevationPropFt;
            return targetInternalZFt - baseOffsetFt;
        }

        private static void SetLevelInternalElevation(
            BimBuildContext b,
            Level lvl,
            double targetInternalZFt,
            string syncKey)
        {
            if (lvl == null) return;
            double curProjZ = lvl.ProjectElevation;
            if (Math.Abs(targetInternalZFt - curProjZ) > 1e-6)
            {
                double targetElevProp = ComputeTargetLevelElevationPropertyFt(targetInternalZFt, curProjZ, lvl.Elevation);
                lvl.Elevation = targetElevProp;
                b.Doc.Regenerate();
            }

            double finalDriftMm = Math.Abs(lvl.ProjectElevation - targetInternalZFt) * 304.8;
            if (finalDriftMm > 0.5)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "placement_verifier",
                    ["severity"] = "warning",
                    ["code"] = "LEVEL_ELEVATION_DRIFT",
                    ["sync_key"] = syncKey,
                    ["delta_mm"] = Math.Round(finalDriftMm, 2),
                    ["message"] = $"Level '{lvl.Name}' (id={lvl.Id.Value}) ProjectElevation drifted {finalDriftMm:F1}mm from IR target."
                });
            }
        }

        private static BimApplyItemResult UpsertLevel(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            double elevFt = b.Ctx.ToFeet(Convert.ToDouble(el["elevation"])) + b.Ctx.OriginFeet.Z;
            string name = JsonCodec.GetString(el, "name");
            bool createView = JsonCodec.GetBool(el, "create_view", false);

            if (existing?.Element is Level existingLvl)
            {
                SetLevelInternalElevation(b, existingLvl, elevFt, syncKey);
                if (!string.IsNullOrEmpty(name) && existingLvl.Name != name)
                    existingLvl.Name = name;
                if (createView)
                    EnsureFloorPlanViewForLevel(b, existingLvl, syncKey);
                return new BimApplyItemResult { Element = existingLvl, Action = "updated_in_place" };
            }

            // Adopt an untracked level (template or copied) if its name matches,
            // or re-key a level tracked under another key of the SAME source.id at the same elevation (ARC-138).
            if (!string.IsNullOrEmpty(name) && b.LevelsByName.TryGetValue(name, out var namedLvl))
            {
                var existingTrack = ElementTracker.TryRead(namedLvl);
                double elevDiffMm = (elevFt - namedLvl.ProjectElevation) * 304.8;
                string decision = ClassifyNamedLevelAdoption(
                    hasNamedLevel: true,
                    namedLevelTracked: existingTrack != null,
                    trackedSourceId: existingTrack?.SourceId,
                    currentSourceId: b.SourceId,
                    elevationDiffMm: elevDiffMm);
                if (decision == "conflict")
                    throw LevelNameConflict(namedLvl, name, syncKey);
                SetLevelInternalElevation(b, namedLvl, elevFt, syncKey);
                if (createView)
                    EnsureFloorPlanViewForLevel(b, namedLvl, syncKey);
                return new BimApplyItemResult { Element = namedLvl, Action = "adopted" };
            }

            var created = Level.Create(b.Doc, elevFt);
            b.Doc.Regenerate();
            // Adjust if the default LevelType uses a non-zero Project Base Point / Survey Point elevation base
            SetLevelInternalElevation(b, created, elevFt, syncKey);
            if (!string.IsNullOrEmpty(name))
                created.Name = name;
            if (createView)
                EnsureFloorPlanViewForLevel(b, created, syncKey);
            return new BimApplyItemResult { Element = created, Action = "created" };
        }

        internal const double LevelRekeyElevationTolMm = 1.0;

        /// <summary>An untracked level with the IR name is adopted; one tracked under another sync_key is a conflict.</summary>
        internal static string ClassifyNamedLevelAdoption(bool hasNamedLevel, bool namedLevelTracked)
        {
            if (!hasNamedLevel)
                return "create";
            return namedLevelTracked ? "conflict" : "adopt";
        }

        /// <summary>
        /// ARC-138: Adopts and re-keys a level tracked under another key of the SAME <paramref name="currentSourceId"/>
        /// when its elevation matches within <see cref="LevelRekeyElevationTolMm"/>; keeps LEVEL_NAME_CONFLICT
        /// for other sources or different elevations.
        /// </summary>
        internal static string ClassifyNamedLevelAdoption(
            bool hasNamedLevel,
            bool namedLevelTracked,
            string trackedSourceId,
            string currentSourceId,
            double elevationDiffMm)
        {
            if (!hasNamedLevel)
                return "create";
            if (!namedLevelTracked)
                return "adopt";
            if (!string.IsNullOrEmpty(currentSourceId) &&
                string.Equals(trackedSourceId, currentSourceId, StringComparison.Ordinal) &&
                Math.Abs(elevationDiffMm) <= LevelRekeyElevationTolMm)
            {
                return "adopt";
            }
            return "conflict";
        }

        private static BimmuxException LevelNameConflict(Level named, string name, string syncKey) =>
            new BimmuxException(
                "LEVEL_NAME_CONFLICT",
                $"Level '{name}' (id={named.Id.Value}) already exists in document and is tracked under another sync_key.",
                hint: "Rename the level in IR, reuse the existing level's sync_key, or omit the level from IR.",
                retryable: false,
                syncKey: syncKey,
                field: "name",
                context: new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["level_name"] = name,
                    ["existing_element_id"] = named.Id.Value
                });

        private static BimmuxException GridNameConflict(Grid named, string name, string syncKey) =>
            new BimmuxException(
                "GRID_NAME_CONFLICT",
                $"Grid '{name}' (id={named.Id.Value}) already exists in document with different geometry; refusing to delete or overwrite foreign grid.",
                hint: "Align the IR grid curve with the existing Revit grid, rename the grid in IR, or omit existing grids from IR.",
                retryable: false,
                syncKey: syncKey,
                field: "name",
                context: new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["grid_name"] = name,
                    ["existing_element_id"] = named.Id.Value
                });

        internal sealed class NamedDatumPlan
        {
            public string Action;
            public long? ElementId;
            public double? MoveMm;
            public BimmuxException Conflict;
        }

        /// <summary>
        /// What apply will do with an untracked IR level or grid: adopt the document element of the same name,
        /// report a name conflict, or create a new one. Read-only, so plan and apply agree (ARC-128).
        /// </summary>
        internal static NamedDatumPlan PlanNamedDatum(
            Document doc,
            Dictionary<string, object> el,
            string kind,
            string syncKey,
            CoordContext ctx,
            Dictionary<string, Level> levelsByName,
            string sourceId = "")
        {
            string name = JsonCodec.GetString(el, "name")?.Trim();
            if (string.IsNullOrEmpty(name))
                return new NamedDatumPlan { Action = "create" };

            if (kind == "level" && levelsByName.TryGetValue(name, out var lvl))
            {
                var existingTrack = ElementTracker.TryRead(lvl);
                double moveMm = (ctx.ToFeet(GetDouble(el, "elevation", 0.0)) + ctx.OriginFeet.Z - lvl.ProjectElevation) * 304.8;
                string decision = ClassifyNamedLevelAdoption(
                    hasNamedLevel: true,
                    namedLevelTracked: existingTrack != null,
                    trackedSourceId: existingTrack?.SourceId,
                    currentSourceId: sourceId,
                    elevationDiffMm: moveMm);
                return new NamedDatumPlan
                {
                    Action = decision,
                    ElementId = lvl.Id.Value,
                    MoveMm = decision == "adopt" && Math.Abs(moveMm) > 0.5 ? Math.Round(moveMm, 1) : (double?)null,
                    Conflict = decision == "conflict" ? LevelNameConflict(lvl, name, syncKey) : null
                };
            }

            if (kind == "grid")
            {
                var named = FindExistingGridByName(doc, name);
                if (named != null)
                {
                    var curve = GeometryConverter.ToRevitCurve(JsonCodec.GetObject(el, "curve"), ctx, doc.Application.ShortCurveTolerance);
                    string decision = ClassifyNamedGridAdoption(true, GridCurvesMatchInPlan(named.Curve, curve));
                    return new NamedDatumPlan
                    {
                        Action = decision,
                        ElementId = named.Id.Value,
                        Conflict = decision == "conflict" ? GridNameConflict(named, name, syncKey) : null
                    };
                }
            }

            return new NamedDatumPlan { Action = "create" };
        }

        private static void EnsureFloorPlanViewForLevel(BimBuildContext b, Level lvl, string syncKey)
        {
            if (lvl == null) return;
            bool hasPlan = new FilteredElementCollector(b.Doc)
                .OfClass(typeof(ViewPlan))
                .Cast<ViewPlan>()
                .Any(v => !v.IsTemplate && v.ViewType == ViewType.FloorPlan && v.GenLevel != null && v.GenLevel.Id == lvl.Id);
            if (hasPlan) return;

            var floorPlanVft = new FilteredElementCollector(b.Doc)
                .OfClass(typeof(ViewFamilyType))
                .Cast<ViewFamilyType>()
                .FirstOrDefault(vft => vft.ViewFamily == ViewFamily.FloorPlan);

            if (floorPlanVft == null)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "level_view",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = $"No FloorPlan ViewFamilyType found; skipped create_view for level '{lvl.Name}'."
                });
                return;
            }

            try
            {
                ViewPlan.Create(b.Doc, floorPlanVft.Id, lvl.Id);
            }
            catch (Exception ex)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "level_view",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Failed creating FloorPlan view for level '{lvl.Name}': {ex.Message}"
                });
            }
        }

        /// <summary>
        /// Pure-managed 2D collinearity check for straight Revit grid axes (ignores Z, direction reversal,
        /// and display-bubble length differences; requires both endpoints of B to lie within <paramref name="tolFt"/>
        /// of line A and vice versa).
        /// </summary>
        internal static bool GridLinesMatchInPlan(
            (double X, double Y) a0,
            (double X, double Y) a1,
            (double X, double Y) b0,
            (double X, double Y) b1,
            double tolFt = 0.00164)
        {
            double dxA = a1.X - a0.X;
            double dyA = a1.Y - a0.Y;
            double lenA = Math.Sqrt(dxA * dxA + dyA * dyA);
            double dxB = b1.X - b0.X;
            double dyB = b1.Y - b0.Y;
            double lenB = Math.Sqrt(dxB * dxB + dyB * dyB);
            if (lenA < 1e-6 || lenB < 1e-6)
                return false;

            double DistToLine((double X, double Y) p, (double X, double Y) l0, double ldx, double ldy, double llen) =>
                Math.Abs((p.X - l0.X) * ldy - (p.Y - l0.Y) * ldx) / llen;

            return DistToLine(b0, a0, dxA, dyA, lenA) <= tolFt
                && DistToLine(b1, a0, dxA, dyA, lenA) <= tolFt
                && DistToLine(a0, b0, dxB, dyB, lenB) <= tolFt
                && DistToLine(a1, b0, dxB, dyB, lenB) <= tolFt;
        }

        internal static bool GridArcsMatchInPlan(
            (double X, double Y) centerA,
            double radiusA,
            (double X, double Y) centerB,
            double radiusB,
            double tolFt = 0.00164)
        {
            double dc = Math.Sqrt(Math.Pow(centerA.X - centerB.X, 2) + Math.Pow(centerA.Y - centerB.Y, 2));
            return dc <= tolFt && Math.Abs(radiusA - radiusB) <= tolFt;
        }

        internal static string ClassifyNamedGridAdoption(bool hasNamedGrid, bool geometryMatches)
        {
            if (!hasNamedGrid)
                return "create";
            return geometryMatches ? "adopt" : "conflict";
        }

        private static bool GridCurvesMatchInPlan(Curve a, Curve b)
        {
            if (a == null || b == null) return false;
            if (a is Line la && b is Line lb)
            {
                var a0 = la.GetEndPoint(0);
                var a1 = la.GetEndPoint(1);
                var b0 = lb.GetEndPoint(0);
                var b1 = lb.GetEndPoint(1);
                return GridLinesMatchInPlan((a0.X, a0.Y), (a1.X, a1.Y), (b0.X, b0.Y), (b1.X, b1.Y));
            }
            if (a is Arc aa && b is Arc ab)
            {
                return GridArcsMatchInPlan((aa.Center.X, aa.Center.Y), aa.Radius, (ab.Center.X, ab.Center.Y), ab.Radius);
            }
            return CurvesMatch(a, b);
        }

        private static Grid FindExistingGridByName(Document doc, string name, ElementId excludeId = null)
        {
            if (doc == null || string.IsNullOrWhiteSpace(name))
                return null;
            string trimmed = name.Trim();
            foreach (Grid g in new FilteredElementCollector(doc).OfClass(typeof(Grid)))
            {
                if (excludeId != null && g.Id == excludeId)
                    continue;
                if (string.Equals(g.Name?.Trim(), trimmed, StringComparison.OrdinalIgnoreCase))
                    return g;
            }
            return null;
        }

        private static BimApplyItemResult UpsertGrid(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var curve = GeometryConverter.ToRevitCurve(JsonCodec.GetObject(el, "curve"), b.Ctx, b.ShortCurveTol);
            string name = JsonCodec.GetString(el, "name")?.Trim();

            bool recreated = false;
            if (existing?.Element is Grid existingGrid)
            {
                if (GridCurvesMatchInPlan(existingGrid.Curve, curve))
                {
                    if (!string.IsNullOrEmpty(name) && !string.Equals(existingGrid.Name, name, StringComparison.Ordinal))
                    {
                        var clashGrid = FindExistingGridByName(b.Doc, name, excludeId: existingGrid.Id);
                        if (clashGrid != null)
                        {
                            throw new BimmuxException(
                                "GRID_NAME_CONFLICT",
                                $"Grid '{name}' (id={clashGrid.Id.Value}) already exists in document; cannot rename tracked grid '{syncKey}' without overwriting foreign grid.",
                                hint: "Rename the grid in IR or omit existing document grids from IR.",
                                retryable: false,
                                syncKey: syncKey,
                                field: "name");
                        }
                        existingGrid.Name = name;
                    }
                    return new BimApplyItemResult { Element = existingGrid, Action = "updated_in_place" };
                }

                b.Doc.Delete(existingGrid.Id);
                recreated = true;
            }
            else if (!string.IsNullOrEmpty(name))
            {
                var namedGrid = FindExistingGridByName(b.Doc, name);
                string decision = ClassifyNamedGridAdoption(
                    namedGrid != null,
                    namedGrid != null && GridCurvesMatchInPlan(namedGrid.Curve, curve));

                if (decision == "adopt")
                {
                    return new BimApplyItemResult { Element = namedGrid, Action = "adopted" };
                }
                if (decision == "conflict")
                {
                    throw GridNameConflict(namedGrid, name, syncKey);
                }
            }

            Grid created;
            if (curve is Line line)
                created = Grid.Create(b.Doc, line);
            else if (curve is Arc arc)
                created = Grid.Create(b.Doc, arc);
            else
                throw new ArgumentException("Grid curve must be 'line' or 'arc'.");

            if (!string.IsNullOrEmpty(name))
                created.Name = name;

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private static BimApplyItemResult UpsertWall(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var baseLevel = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var topLevelName = JsonCodec.GetString(el, "top_level");
            Level topLevel = !string.IsNullOrEmpty(topLevelName) ? ResolveLevel(b, topLevelName, syncKey) : null;

            bool hasCurtainLines = HasCurtainSpec(el);

            var wallType = ResolveWallType(b, JsonCodec.GetString(el, "type_name"), syncKey, preferCurtain: hasCurtainLines);
            bool structural = JsonCodec.GetBool(el, "structural", false);
            bool flipped = JsonCodec.GetBool(el, "flipped", false);
            double baseOffsetFt = b.Ctx.ToFeet(GetDouble(el, "base_offset", 0.0));
            double topOffsetFt = b.Ctx.ToFeet(GetDouble(el, "top_offset", 0.0));

            // Wall (Profile) path — RiR Add Wall (Profile): Wall.Create(doc, IList<Curve> profile, ...)
            // Attempts in-place SketchEditScope update on existing walls first so hosted doors/windows & tags survive.
            if (el.TryGetValue("profile", out var profObj) && profObj is IList<object> rawProfile && rawProfile.Count > 0)
            {
                var profileLoop = GeometryConverter.ToRevitCurveLoop(rawProfile, b.Ctx, b.ShortCurveTol);
                var profileCurves = profileLoop.ToList();
                var baseLevelId = baseLevel.Id;
                var wallTypeId = wallType.Id;
                var locLineProf = JsonCodec.GetString(el, "location_line");

                bool recreated = false;
                if (existing?.Element is Wall oldProfileWall && oldProfileWall.IsValidObject)
                {
                    var oldWallId = oldProfileWall.Id;
                    ElementId wallSketchId = oldProfileWall.SketchId;
                    if (b.TxContext != null && (wallSketchId == null || wallSketchId == ElementId.InvalidElementId) && oldProfileWall.CanHaveProfileSketch())
                    {
                        try
                        {
                            var createdSketch = oldProfileWall.CreateProfileSketch();
                            if (createdSketch != null)
                                wallSketchId = createdSketch.Id;
                        }
                        catch { }
                    }

                    if (b.TxContext != null && wallSketchId != null && wallSketchId != ElementId.InvalidElementId)
                    {
                        bool sketchOk = b.TxContext.RunOutsideTransaction(() =>
                            TryUpdateSketchInPlace(b.Doc, wallSketchId, new List<CurveLoop> { profileLoop }, syncKey, b.Warnings));

                        if (sketchOk)
                        {
                            var updatedWall = b.Doc.GetElement(oldWallId) as Wall;
                            if (updatedWall != null && updatedWall.IsValidObject)
                            {
                                if (updatedWall.GetTypeId() != wallTypeId)
                                    updatedWall.ChangeTypeId(wallTypeId);
                                if (updatedWall.Flipped != flipped)
                                {
                                    try { updatedWall.Flip(); } catch { }
                                }
                                if (!string.IsNullOrEmpty(locLineProf))
                                {
                                    int? val = MapWallLocationLine(locLineProf);
                                    if (val.HasValue)
                                        updatedWall.get_Parameter(BuiltInParameter.WALL_KEY_REF_PARAM)?.Set(val.Value);
                                }
                                if (hasCurtainLines)
                                    SyncCurtainWall(b, updatedWall, el, syncKey);
                                return new BimApplyItemResult { Element = updatedWall, Action = "updated_in_place" };
                            }
                        }
                    }

                    if (b.Doc.GetElement(oldWallId) != null)
                        b.Doc.Delete(oldWallId);
                    recreated = true;
                }

                var profileWall = Wall.Create(b.Doc, profileCurves, wallTypeId, baseLevelId, structural);
                if (flipped)
                {
                    try { profileWall.Flip(); } catch { }
                }

                if (!string.IsNullOrEmpty(locLineProf))
                {
                    int? val = MapWallLocationLine(locLineProf);
                    if (val.HasValue)
                        profileWall.get_Parameter(BuiltInParameter.WALL_KEY_REF_PARAM)?.Set(val.Value);
                }

                if (hasCurtainLines)
                    SyncCurtainWall(b, profileWall, el, syncKey);

                return new BimApplyItemResult { Element = profileWall, Action = recreated ? "recreated" : "created" };
            }

            var curve = GeometryConverter.ToRevitCurve(JsonCodec.GetObject(el, "curve"), b.Ctx, b.ShortCurveTol);

            double heightFt;
            if (el.TryGetValue("height", out var hObj) && hObj != null)
                heightFt = b.Ctx.ToFeet(Convert.ToDouble(hObj));
            else if (topLevel != null)
                heightFt = Math.Max(topLevel.ProjectElevation - baseLevel.ProjectElevation, b.Ctx.ToFeet(300.0));
            else
                heightFt = b.Ctx.ToFeet(3000.0);

            Wall wall;
            string action;

            if (existing?.Element is Wall existingWall)
            {
                wall = existingWall;
                if (wall.GetTypeId() != wallType.Id)
                    wall.ChangeTypeId(wallType.Id);

                if (wall.Location is LocationCurve lc)
                {
                    bool curJoin0 = WallUtils.IsWallJoinAllowedAtEnd(wall, 0);
                    bool curJoin1 = WallUtils.IsWallJoinAllowedAtEnd(wall, 1);
                    var (targetJoin0, targetJoin1) = ResolveWallJoinEnds(el, curJoin0, curJoin1);
                    WallUtils.DisallowWallJoinAtEnd(wall, 0);
                    WallUtils.DisallowWallJoinAtEnd(wall, 1);
                    lc.Curve = curve;
                    b.Doc.Regenerate();
                    if (targetJoin0) WallUtils.AllowWallJoinAtEnd(wall, 0);
                    if (targetJoin1) WallUtils.AllowWallJoinAtEnd(wall, 1);
                }

                var structParam = wall.get_Parameter(BuiltInParameter.WALL_STRUCTURAL_SIGNIFICANT);
                if (structParam != null && !structParam.IsReadOnly)
                    structParam.Set(structural ? 1 : 0);

                if (wall.Flipped != flipped)
                {
                    try { wall.Flip(); } catch { }
                }

                action = "updated_in_place";
            }
            else
            {
                bool recreated = false;
                if (existing?.Element is Wall existingWallRec)
                {
                    b.Doc.Delete(existingWallRec.Id);
                    recreated = true;
                }

                var (targetJoin0, targetJoin1) = ResolveWallJoinEnds(el, null, null);
                wall = Wall.Create(b.Doc, curve, wallType.Id, baseLevel.Id, heightFt, baseOffsetFt, flipped, structural);

                // Prevent Revit auto-join from shifting wall axes/endpoints during creation
                // (especially multi-layer facade walls placed face-to-face).
                if (!targetJoin0) WallUtils.DisallowWallJoinAtEnd(wall, 0);
                if (!targetJoin1) WallUtils.DisallowWallJoinAtEnd(wall, 1);
                if ((!targetJoin0 || !targetJoin1) && wall.Location is LocationCurve newLc)
                {
                    newLc.Curve = curve;
                    b.Doc.Regenerate();
                }
                if (targetJoin0) WallUtils.AllowWallJoinAtEnd(wall, 0);
                if (targetJoin1) WallUtils.AllowWallJoinAtEnd(wall, 1);

                action = recreated ? "recreated" : "created";
            }

            wall.get_Parameter(BuiltInParameter.WALL_BASE_CONSTRAINT)?.Set(baseLevel.Id);
            wall.get_Parameter(BuiltInParameter.WALL_BASE_OFFSET)?.Set(baseOffsetFt);

            if (topLevel != null)
            {
                wall.get_Parameter(BuiltInParameter.WALL_HEIGHT_TYPE)?.Set(topLevel.Id);
                wall.get_Parameter(BuiltInParameter.WALL_TOP_OFFSET)?.Set(topOffsetFt);
            }
            else
            {
                wall.get_Parameter(BuiltInParameter.WALL_HEIGHT_TYPE)?.Set(ElementId.InvalidElementId);
                wall.get_Parameter(BuiltInParameter.WALL_USER_HEIGHT_PARAM)?.Set(heightFt);
            }

            var locLine = JsonCodec.GetString(el, "location_line");
            if (!string.IsNullOrEmpty(locLine))
            {
                int? val = MapWallLocationLine(locLine);
                if (val.HasValue)
                    wall.get_Parameter(BuiltInParameter.WALL_KEY_REF_PARAM)?.Set(val.Value);
            }

            if (hasCurtainLines)
                SyncCurtainWall(b, wall, el, syncKey);

            VerifyWallCurveAndWarn(b, wall, curve, syncKey);

            return new BimApplyItemResult { Element = wall, Action = action };
        }

        /// <summary>
        /// Pure-managed wall end-join policy resolver:
        /// - Explicit <c>join_ends</c> in IR sets both ends (create and update).
        /// - When omitted on creation (<paramref name="existingJoin0"/> == null), defaults to (false, false)
        ///   so Revit auto-join does not shift wall axes or endpoints.
        /// - When omitted on update, preserves the existing wall's join flags so repeated apply is idempotent.
        /// </summary>
        internal static (bool Join0, bool Join1) ResolveWallJoinEnds(
            Dictionary<string, object> el,
            bool? existingJoin0,
            bool? existingJoin1)
        {
            if (el != null && el.TryGetValue("join_ends", out var raw) && raw != null)
            {
                bool allow = JsonCodec.GetBool(el, "join_ends", false);
                return (allow, allow);
            }

            if (existingJoin0.HasValue && existingJoin1.HasValue)
                return (existingJoin0.Value, existingJoin1.Value);

            return (false, false);
        }

        internal static (bool ExceedsTolerance, double MaxDriftMm, double StartDriftMm, double EndDriftMm, double MidDriftMm)
            EvaluateWallCurveDeviationMm(
                (double X, double Y, double Z) expStartFt,
                (double X, double Y, double Z) expEndFt,
                (double X, double Y, double Z) actStartFt,
                (double X, double Y, double Z) actEndFt,
                (double X, double Y, double Z)? expMidFt = null,
                (double X, double Y, double Z)? actMidFt = null,
                double toleranceMm = 0.5)
        {
            const double MmPerFoot = 304.8;
            double DistXyMm((double X, double Y, double Z) a, (double X, double Y, double Z) b)
            {
                double dx = (b.X - a.X) * MmPerFoot;
                double dy = (b.Y - a.Y) * MmPerFoot;
                return Math.Sqrt(dx * dx + dy * dy);
            }

            double d0 = DistXyMm(expStartFt, actStartFt);
            double d1 = DistXyMm(expEndFt, actEndFt);
            double dm = (expMidFt.HasValue && actMidFt.HasValue) ? DistXyMm(expMidFt.Value, actMidFt.Value) : 0.0;
            double maxD = Math.Max(Math.Max(d0, d1), dm);
            return (maxD > toleranceMm, maxD, d0, d1, dm);
        }

        private static void VerifyWallCurveAndWarn(
            BimBuildContext b,
            Wall wall,
            Curve expectedCurve,
            string syncKey,
            double toleranceMm = 0.5)
        {
            if (b == null || wall == null || expectedCurve == null)
                return;

            b.Doc.Regenerate();
            if (!(wall.Location is LocationCurve lc) || lc.Curve == null)
                return;

            var actCurve = lc.Curve;
            var e0 = expectedCurve.GetEndPoint(0);
            var e1 = expectedCurve.GetEndPoint(1);
            var em = expectedCurve.Evaluate(0.5, true);
            var a0 = actCurve.GetEndPoint(0);
            var a1 = actCurve.GetEndPoint(1);
            var am = actCurve.Evaluate(0.5, true);

            var (exceeds, maxDrift, d0, d1, dm) = EvaluateWallCurveDeviationMm(
                (e0.X, e0.Y, e0.Z),
                (e1.X, e1.Y, e1.Z),
                (a0.X, a0.Y, a0.Z),
                (a1.X, a1.Y, a1.Z),
                (em.X, em.Y, em.Z),
                (am.X, am.Y, am.Z),
                toleranceMm);

            if (exceeds)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "placement_verifier",
                    ["severity"] = "warning",
                    ["code"] = "WALL_AXIS_DRIFT",
                    ["sync_key"] = syncKey,
                    ["max_drift_mm"] = Math.Round(maxDrift, 2),
                    ["start_drift_mm"] = Math.Round(d0, 2),
                    ["end_drift_mm"] = Math.Round(d1, 2),
                    ["mid_drift_mm"] = Math.Round(dm, 2),
                    ["message"] = $"Wall '{syncKey}' (id={wall.Id.Value}) axis/endpoints drifted {maxDrift:F1}mm from IR curve (start={d0:F1}mm, mid={dm:F1}mm, end={d1:F1}mm)."
                });
            }
        }

        private static BimApplyItemResult UpsertFloor(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var floorType = ResolveFloorType(b, JsonCodec.GetString(el, "type_name"), syncKey);
            double offsetFt = b.Ctx.ToFeet(GetDouble(el, "offset", 0.0));
            bool structural = JsonCodec.GetBool(el, "structural", false);

            var loops = BuildLoopsWithOpenings(b, el);

            var levelId = level.Id;
            var floorTypeId = floorType.Id;

            bool recreated = false;
            if (existing?.Element is Floor existingFloor)
            {
                var floorId = existingFloor.Id;
                var sketchId = existingFloor.SketchId;

                if (b.TxContext != null && sketchId != null && sketchId != ElementId.InvalidElementId)
                {
                    bool sketchOk = b.TxContext.RunOutsideTransaction(() =>
                        TryUpdateSketchInPlace(b.Doc, sketchId, loops, syncKey, b.Warnings));

                    if (sketchOk)
                    {
                        var updatedFloor = b.Doc.GetElement(floorId) as Floor;
                        if (updatedFloor != null)
                        {
                            if (updatedFloor.GetTypeId() != floorTypeId)
                                updatedFloor.ChangeTypeId(floorTypeId);
                            var lvlParam = updatedFloor.get_Parameter(BuiltInParameter.LEVEL_PARAM);
                            if (lvlParam != null && !lvlParam.IsReadOnly && updatedFloor.LevelId != levelId)
                                lvlParam.Set(levelId);
                            updatedFloor.get_Parameter(BuiltInParameter.FLOOR_HEIGHTABOVELEVEL_PARAM)?.Set(offsetFt);
                            updatedFloor.get_Parameter(BuiltInParameter.FLOOR_PARAM_IS_STRUCTURAL)?.Set(structural ? 1 : 0);
                            return new BimApplyItemResult { Element = updatedFloor, Action = "updated_in_place" };
                        }
                    }
                }

                if (b.Doc.GetElement(floorId) != null)
                    b.Doc.Delete(floorId);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            var created = Floor.Create(b.Doc, loops, floorTypeId, levelId);
            created.get_Parameter(BuiltInParameter.FLOOR_HEIGHTABOVELEVEL_PARAM)?.Set(offsetFt);
            created.get_Parameter(BuiltInParameter.FLOOR_PARAM_IS_STRUCTURAL)?.Set(structural ? 1 : 0);

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private static BimApplyItemResult UpsertCeiling(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var ceilingType = ResolveCeilingType(b, JsonCodec.GetString(el, "type_name"), syncKey);
            double offsetFt = b.Ctx.ToFeet(GetDouble(el, "offset", 2700.0));

            var loops = BuildLoopsWithOpenings(b, el);

            var levelId = level.Id;
            var ceilingTypeId = ceilingType.Id;

            bool recreated = false;
            if (existing?.Element is Ceiling existingCeiling)
            {
                var ceilingId = existingCeiling.Id;
                var sketchId = existingCeiling.SketchId;

                if (b.TxContext != null && sketchId != null && sketchId != ElementId.InvalidElementId)
                {
                    bool sketchOk = b.TxContext.RunOutsideTransaction(() =>
                        TryUpdateSketchInPlace(b.Doc, sketchId, loops, syncKey, b.Warnings));

                    if (sketchOk)
                    {
                        var updatedCeiling = b.Doc.GetElement(ceilingId) as Ceiling;
                        if (updatedCeiling != null)
                        {
                            if (updatedCeiling.GetTypeId() != ceilingTypeId)
                                updatedCeiling.ChangeTypeId(ceilingTypeId);
                            var lvlParam = updatedCeiling.get_Parameter(BuiltInParameter.LEVEL_PARAM);
                            if (lvlParam != null && !lvlParam.IsReadOnly && updatedCeiling.LevelId != levelId)
                                lvlParam.Set(levelId);
                            updatedCeiling.get_Parameter(BuiltInParameter.CEILING_HEIGHTABOVELEVEL_PARAM)?.Set(offsetFt);
                            return new BimApplyItemResult { Element = updatedCeiling, Action = "updated_in_place" };
                        }
                    }
                }

                if (b.Doc.GetElement(ceilingId) != null)
                    b.Doc.Delete(ceilingId);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            var created = Ceiling.Create(b.Doc, loops, ceilingTypeId, levelId);
            created.get_Parameter(BuiltInParameter.CEILING_HEIGHTABOVELEVEL_PARAM)?.Set(offsetFt);

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private static BimApplyItemResult UpsertRoof(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var roofType = ResolveRoofType(b, JsonCodec.GetString(el, "type_name"), syncKey);
            double offsetFt = b.Ctx.ToFeet(GetDouble(el, "offset", 0.0));
            double? slopeDeg = TryGetOptionalDouble(el, "slope_deg");

            var loops = BuildLoopsWithOpenings(b, el);

            var levelId = level.Id;
            var roofTypeId = roofType.Id;

            bool recreated = false;
            if (existing?.Element is FootPrintRoof existingRoof)
            {
                var roofId = existingRoof.Id;
                ElementId roofSketchId = existingRoof
                    .GetDependentElements(new ElementClassFilter(typeof(Sketch)))
                    .FirstOrDefault();

                if (b.TxContext != null && roofSketchId != null && roofSketchId != ElementId.InvalidElementId)
                {
                    var outerOnly = new List<CurveLoop> { loops[0] };
                    bool sketchOk = b.TxContext.RunOutsideTransaction(() =>
                        TryUpdateSketchInPlace(b.Doc, roofSketchId, outerOnly, syncKey, b.Warnings, createdCurves =>
                        {
                            var roofInScope = b.Doc.GetElement(roofId) as FootPrintRoof;
                            if (roofInScope == null) return;
                            bool defineSlope = slopeDeg.HasValue && slopeDeg.Value > 0.0 && slopeDeg.Value < 89.9;
                            double slopeTan = defineSlope ? Math.Tan(slopeDeg.Value * Math.PI / 180.0) : 0.0;
                            foreach (var mc in createdCurves)
                            {
                                try
                                {
                                    roofInScope.set_DefinesSlope(mc, defineSlope);
                                    if (defineSlope)
                                        roofInScope.set_SlopeAngle(mc, slopeTan);
                                }
                                catch { }
                            }
                        }));

                    if (sketchOk)
                    {
                        var updatedRoof = b.Doc.GetElement(roofId) as FootPrintRoof;
                        if (updatedRoof != null)
                        {
                            // Remove stale untracked inline openings before re-cutting current openings[]
                            var staleOpenings = updatedRoof
                                .GetDependentElements(new ElementClassFilter(typeof(Opening)))
                                .Where(oid =>
                                {
                                    var opEl = b.Doc.GetElement(oid);
                                    return opEl != null && ElementTracker.TryRead(opEl) == null;
                                })
                                .ToList();
                            if (staleOpenings.Count > 0)
                            {
                                try { b.Doc.Delete(staleOpenings); } catch { }
                            }

                            if (updatedRoof.GetTypeId() != roofTypeId)
                                updatedRoof.ChangeTypeId(roofTypeId);
                            var lvlParam = updatedRoof.get_Parameter(BuiltInParameter.ROOF_BASE_LEVEL_PARAM)
                                ?? updatedRoof.get_Parameter(BuiltInParameter.ROOF_CONSTRAINT_LEVEL_PARAM);
                            if (lvlParam != null && !lvlParam.IsReadOnly && updatedRoof.LevelId != levelId)
                                lvlParam.Set(levelId);
                            updatedRoof.get_Parameter(BuiltInParameter.ROOF_LEVEL_OFFSET_PARAM)?.Set(offsetFt);

                            CutRoofOpenings(b, updatedRoof, loops, syncKey);
                            return new BimApplyItemResult { Element = updatedRoof, Action = "updated_in_place" };
                        }
                    }
                }

                if (b.Doc.GetElement(roofId) != null)
                    b.Doc.Delete(roofId);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            var curveArray = new CurveArray();
            foreach (var c in loops[0])
                curveArray.Append(c);

            var freshLevel = b.Doc.GetElement(levelId) as Level ?? level;
            var freshRoofType = b.Doc.GetElement(roofTypeId) as RoofType ?? roofType;
            ModelCurveArray mapping = new ModelCurveArray();
            var created = b.Doc.Create.NewFootPrintRoof(curveArray, freshLevel, freshRoofType, out mapping);
            created.get_Parameter(BuiltInParameter.ROOF_LEVEL_OFFSET_PARAM)?.Set(offsetFt);

            if (slopeDeg.HasValue && slopeDeg.Value > 0.0 && slopeDeg.Value < 89.9 && mapping != null)
            {
                double slopeTan = Math.Tan(slopeDeg.Value * Math.PI / 180.0);
                foreach (ModelCurve mc in mapping)
                {
                    try
                    {
                        created.set_DefinesSlope(mc, true);
                        created.set_SlopeAngle(mc, slopeTan);
                    }
                    catch (Exception ex)
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "roof_slope",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["message"] = $"Failed setting roof slope ({slopeDeg.Value} deg): {ex.Message}"
                        });
                    }
                }
            }

            CutRoofOpenings(b, created, loops, syncKey);

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private static void CutRoofOpenings(BimBuildContext b, FootPrintRoof roof, IList<CurveLoop> loops, string syncKey)
        {
            if (roof == null || loops == null || loops.Count <= 1) return;
            b.Doc.Regenerate();
            for (int i = 1; i < loops.Count; i++)
            {
                try
                {
                    var opArr = new CurveArray();
                    foreach (var c in loops[i])
                        opArr.Append(c);
                    b.Doc.Create.NewOpening(roof, opArr, true);
                }
                catch (Exception ex)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "roof_opening",
                        ["severity"] = "warning",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Failed cutting roof opening #{i}: {ex.Message}"
                    });
                }
            }
        }

        private static bool TryUpdateSketchInPlace(
            Document doc,
            ElementId sketchId,
            IList<CurveLoop> loops,
            string syncKey,
            List<Dictionary<string, object>> warnings,
            Action<List<ModelCurve>> onCurvesCreated = null)
        {
            if (sketchId == null || sketchId == ElementId.InvalidElementId)
                return false;
            if (loops == null || loops.Count == 0)
                return false;

            using (var scope = new SketchEditScope(doc, "bimmux edit sketch"))
            {
                if (!scope.IsPermitted)
                {
                    AddSketchWarning(warnings, syncKey, "SketchEditScope is not permitted in current document state; falling back to recreate.");
                    return false;
                }

                if (!scope.IsSketchEditingSupported(sketchId))
                {
                    AddSketchWarning(warnings, syncKey, $"Sketch editing is not supported for sketch {sketchId.Value}; falling back to recreate.");
                    return false;
                }

                try
                {
                    scope.Start(sketchId);

                    var sketch = doc.GetElement(sketchId) as Sketch;
                    var sketchPlane = sketch?.SketchPlane;
                    if (sketch == null || sketchPlane == null)
                    {
                        if (scope.IsActive) scope.Cancel();
                        AddSketchWarning(warnings, syncKey, $"Sketch {sketchId.Value} or its SketchPlane is missing; falling back to recreate.");
                        return false;
                    }

                    var plane = sketchPlane.GetPlane();
                    double shortTol = doc.Application.ShortCurveTolerance;
                    var createdModelCurves = new List<ModelCurve>();

                    using (var stx = new Transaction(doc, "bimmux update sketch curves"))
                    {
                        var txPrep = new BimmuxFailuresPreprocessor(false);
                        var txOpts = stx.GetFailureHandlingOptions();
                        txOpts.SetFailuresPreprocessor(txPrep);
                        txOpts.SetClearAfterRollback(true);
                        stx.SetFailureHandlingOptions(txOpts);

                        stx.Start();

                        // Delete only existing sketch ModelCurve elements (preserve ReferencePlanes, Dimensions, SketchPlane)
                        var oldCurveIds = new List<ElementId>();
                        foreach (var eid in sketch.GetAllElements())
                        {
                            var elem = doc.GetElement(eid);
                            if (elem is ModelCurve mc && !mc.IsReferenceLine)
                                oldCurveIds.Add(eid);
                        }

                        if (oldCurveIds.Count > 0)
                            doc.Delete(oldCurveIds);

                        foreach (var loop in loops)
                        {
                            foreach (Curve c in loop)
                            {
                                var planarCurve = ProjectCurveOntoPlane(c, plane, shortTol);
                                var mc = doc.Create.NewModelCurve(planarCurve, sketchPlane);
                                if (mc != null)
                                    createdModelCurves.Add(mc);
                            }
                        }

                        onCurvesCreated?.Invoke(createdModelCurves);

                        var txStatus = stx.Commit();
                        if (txPrep.CapturedWarnings.Count > 0)
                            warnings.AddRange(txPrep.CapturedWarnings);

                        if (txStatus != TransactionStatus.Committed)
                        {
                            if (scope.IsActive) scope.Cancel();
                            AddSketchWarning(warnings, syncKey, $"Inner sketch transaction finished with status '{txStatus}'; falling back to recreate.");
                            return false;
                        }
                    }

                    var commitPrep = new BimmuxFailuresPreprocessor(false);
                    scope.Commit(commitPrep);
                    if (commitPrep.CapturedWarnings.Count > 0)
                        warnings.AddRange(commitPrep.CapturedWarnings);

                    if (scope.IsActive)
                    {
                        scope.Cancel();
                        AddSketchWarning(warnings, syncKey, "SketchEditScope remained active after Commit; cancelled and falling back to recreate.");
                        return false;
                    }

                    return true;
                }
                catch (Exception ex)
                {
                    try
                    {
                        if (scope.IsActive)
                            scope.Cancel();
                    }
                    catch { }

                    AddSketchWarning(warnings, syncKey, $"SketchEditScope update failed ({ex.Message}); falling back to recreate.");
                    return false;
                }
            }
        }

        private static Curve ProjectCurveOntoPlane(Curve c, Plane plane, double shortCurveTol)
        {
            var n = plane.Normal;
            var orig = plane.Origin;
            var p0 = c.GetEndPoint(0);
            var p1 = c.GetEndPoint(1);
            var pMid = c.Evaluate(0.5, true);

            double d0 = (p0 - orig).DotProduct(n);
            double d1 = (p1 - orig).DotProduct(n);
            double dMid = (pMid - orig).DotProduct(n);

            if (Math.Abs(d0) < 1e-6 && Math.Abs(d1) < 1e-6 && Math.Abs(dMid) < 1e-6)
                return c;

            // Curve is parallel to sketch plane: pure normal translation preserves exact geometry
            if (Math.Abs(d0 - d1) < 1e-6 && Math.Abs(d0 - dMid) < 1e-6)
                return c.CreateTransformed(Transform.CreateTranslation(n.Multiply(-d0)));

            XYZ ProjectPt(XYZ pt) => pt - n.Multiply((pt - orig).DotProduct(n));

            if (c is Line)
            {
                var q0 = ProjectPt(p0);
                var q1 = ProjectPt(p1);
                if (q0.DistanceTo(q1) <= shortCurveTol)
                    throw new InvalidOperationException("Projected sketch line is shorter than Revit short-curve tolerance.");
                return Line.CreateBound(q0, q1);
            }

            if (c is Arc)
            {
                return Arc.Create(ProjectPt(p0), ProjectPt(p1), ProjectPt(pMid));
            }

            if (c is NurbSpline nurbs)
            {
                var pts = new List<XYZ>(nurbs.CtrlPoints.Count);
                foreach (var cp in nurbs.CtrlPoints)
                    pts.Add(ProjectPt(cp));

                var knots = new List<double>();
                foreach (double k in nurbs.Knots)
                    knots.Add(k);

                var weights = new List<double>();
                foreach (double w in nurbs.Weights)
                    weights.Add(w);

                return NurbSpline.CreateCurve(nurbs.Degree, knots, pts, weights);
            }

            return c.CreateTransformed(Transform.CreateTranslation(n.Multiply(-d0)));
        }

        private static void AddSketchWarning(List<Dictionary<string, object>> warnings, string syncKey, string message)
        {
            warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "sketch_edit_scope",
                ["severity"] = "warning",
                ["sync_key"] = syncKey,
                ["message"] = message
            });
        }

        private static BimApplyItemResult UpsertToposolid(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var topoType = ResolveToposolidType(b, JsonCodec.GetString(el, "type_name"), syncKey);

            var outerLoop = GeometryConverter.ToRevitCurveLoop(GeometryConverter.GetList(el, "boundary"), b.Ctx, b.ShortCurveTol);
            var loops = new List<CurveLoop> { outerLoop };

            var points = new List<XYZ>();
            if (el.TryGetValue("points", out var ptsObj) && ptsObj is IList<object> rawPts)
            {
                foreach (var p in rawPts)
                {
                    if (p is IList<object> pArr && pArr.Count == 3)
                        points.Add(b.Ctx.ToRevitXyz(pArr));
                }
            }

            IList<object> subDivs = (el.TryGetValue("sub_divisions", out var sdObj) && sdObj is IList<object> sdList && sdList.Count > 0)
                ? sdList
                : null;

            var levelId = level.Id;
            var topoTypeId = topoType.Id;

            bool recreated = false;
            if (existing?.Element is Toposolid oldTopo)
            {
                var topoId = oldTopo.Id;
                var sketchId = oldTopo.SketchId;

                if (subDivs == null && b.TxContext != null && sketchId != null && sketchId != ElementId.InvalidElementId)
                {
                    bool sketchOk = b.TxContext.RunOutsideTransaction(() =>
                        TryUpdateSketchInPlace(b.Doc, sketchId, loops, syncKey, b.Warnings));

                    if (sketchOk)
                    {
                        var updatedTopo = b.Doc.GetElement(topoId) as Toposolid;
                        if (updatedTopo != null)
                        {
                            try
                            {
                                if (updatedTopo.GetTypeId() != topoTypeId)
                                    updatedTopo.ChangeTypeId(topoTypeId);
                                var lvlParam = updatedTopo.get_Parameter(BuiltInParameter.LEVEL_PARAM);
                                if (lvlParam != null && !lvlParam.IsReadOnly && updatedTopo.LevelId != levelId)
                                    lvlParam.Set(levelId);

                                var sse = updatedTopo.GetSlabShapeEditor();
                                if (sse != null)
                                {
                                    if (points.Count > 0)
                                    {
                                        sse.Enable();
                                        sse.ResetSlabShape();
                                        sse.AddPoints(points);
                                    }
                                    else if (sse.IsEnabled)
                                    {
                                        sse.ResetSlabShape();
                                    }
                                }

                                return new BimApplyItemResult { Element = updatedTopo, Action = "updated_in_place" };
                            }
                            catch (Exception ex)
                            {
                                AddSketchWarning(b.Warnings, syncKey, $"Toposolid post-sketch update failed ({ex.Message}); falling back to recreate.");
                            }
                        }
                    }
                }

                if (b.Doc.GetElement(topoId) != null)
                    b.Doc.Delete(topoId);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            Toposolid created = points.Count > 0
                ? Toposolid.Create(b.Doc, loops, points, topoTypeId, levelId)
                : Toposolid.Create(b.Doc, loops, topoTypeId, levelId);

            if (subDivs != null)
            {
                b.Doc.Regenerate();
                foreach (var sd in subDivs)
                {
                    if (!(sd is IList<object> sdCurves) || sdCurves.Count == 0) continue;
                    try
                    {
                        var sdLoop = GeometryConverter.ToRevitCurveLoop(sdCurves, b.Ctx, b.ShortCurveTol);
                        created.CreateSubDivision(b.Doc, new List<CurveLoop> { sdLoop });
                    }
                    catch (Exception ex)
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "toposolid",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["message"] = $"Toposolid Sub-Division failed: {ex.Message}"
                        });
                    }
                }
            }

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private static BimApplyItemResult UpsertOpening(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var hostKey = JsonCodec.GetString(el, "host_sync_key", string.Empty);
            if (!b.ElementsBySyncKey.TryGetValue(hostKey, out var host))
                throw new InvalidOperationException($"Opening host_sync_key '{hostKey}' not found in document.");

            var loop = GeometryConverter.ToRevitCurveLoop(GeometryConverter.GetList(el, "boundary"), b.Ctx, b.ShortCurveTol);

            bool recreated = false;
            if (existing?.Element is Opening existingOpening)
            {
                b.Doc.Delete(existingOpening.Id);
                recreated = true;
            }

            Opening created;
            if (host is Wall hostWall)
            {
                var pts = new List<XYZ>();
                foreach (var c in loop)
                {
                    pts.Add(c.GetEndPoint(0));
                    pts.Add(c.GetEndPoint(1));
                }
                var minPt = new XYZ(pts.Min(p => p.X), pts.Min(p => p.Y), pts.Min(p => p.Z));
                var maxPt = new XYZ(pts.Max(p => p.X), pts.Max(p => p.Y), pts.Max(p => p.Z));
                created = b.Doc.Create.NewOpening(hostWall, minPt, maxPt);
            }
            else
            {
                var curveArray = new CurveArray();
                foreach (var c in loop) curveArray.Append(c);
                created = b.Doc.Create.NewOpening(host, curveArray, true);
            }

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private static BimApplyItemResult UpsertRoom(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var pt = ResolveSpatialLocation(b, el, "Room");
            var name = JsonCodec.GetString(el, "name");
            var number = JsonCodec.GetString(el, "number");

            bool recreated = false;
            if (existing?.Element is Room existingRoom)
            {
                if (existingRoom.LevelId == level.Id)
                {
                    if (existingRoom.Location is LocationPoint lp)
                    {
                        var delta = new XYZ(pt.X - lp.Point.X, pt.Y - lp.Point.Y, 0.0);
                        if (delta.GetLength() > 1e-6)
                            ElementTransformUtils.MoveElement(b.Doc, existingRoom.Id, delta);
                    }
                    if (!string.IsNullOrEmpty(name))
                        existingRoom.Name = name;
                    if (!string.IsNullOrEmpty(number))
                        existingRoom.Number = number;
                    return new BimApplyItemResult { Element = existingRoom, Action = "updated_in_place" };
                }

                b.Doc.Delete(existingRoom.Id);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            var created = b.Doc.Create.NewRoom(level, new UV(pt.X, pt.Y));
            if (created == null)
                throw new InvalidOperationException($"Revit returned null creating Room '{syncKey}' on level '{level.Name}'.");

            if (!string.IsNullOrEmpty(name))
                created.Name = name;
            if (!string.IsNullOrEmpty(number))
                created.Number = number;

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        internal static string ResolveRequestedAreaScheme(Dictionary<string, object> el)
        {
            if (el == null) return string.Empty;
            var direct = JsonCodec.GetString(el, "area_scheme", string.Empty)?.Trim();
            if (!string.IsNullOrEmpty(direct))
                return direct;
            if (el.TryGetValue("parameters", out var pObj) && pObj is Dictionary<string, object> pDict)
            {
                var fromParam = JsonCodec.GetString(pDict, "AreaScheme", string.Empty)?.Trim();
                if (!string.IsNullOrEmpty(fromParam))
                    return fromParam;
                var fromSnake = JsonCodec.GetString(pDict, "area_scheme", string.Empty)?.Trim();
                if (!string.IsNullOrEmpty(fromSnake))
                    return fromSnake;
            }
            return string.Empty;
        }

        internal static int SelectAreaPlanIndex(IReadOnlyList<string> candidateSchemes, string requestedScheme)
        {
            if (candidateSchemes == null || candidateSchemes.Count == 0)
                return -1;
            var req = (requestedScheme ?? string.Empty).Trim();
            if (string.IsNullOrEmpty(req))
                return 0;
            for (int i = 0; i < candidateSchemes.Count; i++)
            {
                if (string.Equals((candidateSchemes[i] ?? string.Empty).Trim(), req, StringComparison.Ordinal))
                    return i;
            }
            for (int i = 0; i < candidateSchemes.Count; i++)
            {
                if (string.Equals((candidateSchemes[i] ?? string.Empty).Trim(), req, StringComparison.OrdinalIgnoreCase))
                    return i;
            }
            return -1;
        }

        internal static string AreaBoundaryOwnerTag(string syncKey)
        {
            return "bimmux:area_boundary:" + (syncKey ?? string.Empty).Trim();
        }

        internal static bool IsOwnedAreaBoundaryComment(string comment, string syncKey)
        {
            if (string.IsNullOrWhiteSpace(comment) || string.IsNullOrWhiteSpace(syncKey))
                return false;
            return string.Equals(comment.Trim(), AreaBoundaryOwnerTag(syncKey), StringComparison.Ordinal);
        }

        internal static List<IList<object>> CollectAreaBoundaryLoops(Dictionary<string, object> el)
        {
            var loops = new List<IList<object>>();
            if (el == null) return loops;

            if (el.TryGetValue("boundary", out var bndObj) && bndObj is IList<object> bndList && bndList.Count >= 3)
            {
                loops.Add(bndList);
            }
            if (el.TryGetValue("openings", out var opsObj) && opsObj is IList<object> openings)
            {
                foreach (var op in openings)
                {
                    if (op is IList<object> opLoop && opLoop.Count >= 3)
                    {
                        loops.Add(opLoop);
                    }
                    else if (op is Dictionary<string, object> opDict
                        && opDict.TryGetValue("boundary", out var innerObj)
                        && innerObj is IList<object> innerLoop
                        && innerLoop.Count >= 3)
                    {
                        loops.Add(innerLoop);
                    }
                }
            }
            return loops;
        }

        internal static int DeleteOwnedAreaBoundaryLines(Document doc, string syncKey, ElementId viewFilterId = null)
        {
            if (doc == null || string.IsNullOrWhiteSpace(syncKey))
                return 0;

            var collector = viewFilterId != null
                ? new FilteredElementCollector(doc, viewFilterId)
                : new FilteredElementCollector(doc);

            var ownedIds = new List<ElementId>();
            foreach (var elem in collector.OfCategory(BuiltInCategory.OST_AreaSchemeLines).WhereElementIsNotElementType())
            {
                var p = elem.get_Parameter(BuiltInParameter.ALL_MODEL_INSTANCE_COMMENTS);
                if (p != null && IsOwnedAreaBoundaryComment(p.AsString(), syncKey))
                {
                    ownedIds.Add(elem.Id);
                }
            }

            if (ownedIds.Count > 0)
                doc.Delete(ownedIds);

            return ownedIds.Count;
        }

        private static int SyncAreaBoundaryLines(
            BimBuildContext b,
            ViewPlan areaPlan,
            Dictionary<string, object> el,
            string syncKey)
        {
            var rawLoops = CollectAreaBoundaryLoops(el);
            if (rawLoops.Count == 0)
                return 0;

            // Remove any previous bimmux-owned boundary lines for this sync_key before drawing fresh loops
            DeleteOwnedAreaBoundaryLines(b.Doc, syncKey);

            double zFt = areaPlan.GenLevel != null ? areaPlan.GenLevel.Elevation : 0.0;
            var levelPlane = Plane.CreateByNormalAndOrigin(XYZ.BasisZ, new XYZ(0.0, 0.0, zFt));
            var sketchPlane = areaPlan.SketchPlane ?? SketchPlane.Create(b.Doc, levelPlane);
            var ownerTag = AreaBoundaryOwnerTag(syncKey);

            int createdCount = 0;
            foreach (var rawLoop in rawLoops)
            {
                var curveLoop = GeometryConverter.ToRevitCurveLoop(rawLoop, b.Ctx, b.ShortCurveTol);
                foreach (Curve c in curveLoop)
                {
                    var planarCurve = ProjectCurveOntoPlane(c, levelPlane, b.ShortCurveTol);
                    if (planarCurve == null || planarCurve.Length <= b.ShortCurveTol)
                        continue;

                    var boundaryLine = b.Doc.Create.NewAreaBoundaryLine(sketchPlane, planarCurve, areaPlan);
                    if (boundaryLine != null)
                    {
                        var commentParam = boundaryLine.get_Parameter(BuiltInParameter.ALL_MODEL_INSTANCE_COMMENTS);
                        if (commentParam != null && !commentParam.IsReadOnly)
                            commentParam.Set(ownerTag);
                        createdCount++;
                    }
                }
            }

            if (createdCount > 0)
                b.Doc.Regenerate();

            return createdCount;
        }

        private static BimApplyItemResult UpsertArea(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var pt = ResolveSpatialLocation(b, el, "Area");
            var name = JsonCodec.GetString(el, "name");
            var number = JsonCodec.GetString(el, "number");
            var requestedScheme = ResolveRequestedAreaScheme(el);

            var areaPlansOnLevel = new FilteredElementCollector(b.Doc)
                .OfClass(typeof(ViewPlan))
                .Cast<ViewPlan>()
                .Where(v => !v.IsTemplate && v.ViewType == ViewType.AreaPlan && v.GenLevel != null && v.GenLevel.Id == level.Id)
                .ToList();

            var candidateSchemeNames = areaPlansOnLevel
                .Select(v => v.AreaScheme?.Name ?? string.Empty)
                .ToList();
            int selectedIdx = SelectAreaPlanIndex(candidateSchemeNames, requestedScheme);

            bool recreated = false;
            if (existing?.Element is Area existingArea)
            {
                bool sameScheme = string.IsNullOrEmpty(requestedScheme)
                    || string.Equals((existingArea.AreaScheme?.Name ?? string.Empty).Trim(), requestedScheme, StringComparison.OrdinalIgnoreCase);

                if (existingArea.LevelId == level.Id && sameScheme)
                {
                    // Update boundary lines on the matching AreaPlan when boundary is present in IR
                    if (selectedIdx >= 0)
                    {
                        SyncAreaBoundaryLines(b, areaPlansOnLevel[selectedIdx], el, syncKey);
                    }
                    else
                    {
                        // Match existing Area's scheme if no explicit scheme was requested
                        var curScheme = (existingArea.AreaScheme?.Name ?? string.Empty).Trim();
                        int curIdx = SelectAreaPlanIndex(candidateSchemeNames, curScheme);
                        if (curIdx >= 0)
                            SyncAreaBoundaryLines(b, areaPlansOnLevel[curIdx], el, syncKey);
                    }

                    if (existingArea.Location is LocationPoint lp)
                    {
                        var delta = new XYZ(pt.X - lp.Point.X, pt.Y - lp.Point.Y, 0.0);
                        if (delta.GetLength() > 1e-6)
                            ElementTransformUtils.MoveElement(b.Doc, existingArea.Id, delta);
                    }
                    if (!string.IsNullOrEmpty(name))
                        existingArea.Name = name;
                    if (!string.IsNullOrEmpty(number))
                        existingArea.Number = number;
                    return new BimApplyItemResult { Element = existingArea, Action = "updated_in_place" };
                }

                DeleteOwnedAreaBoundaryLines(b.Doc, syncKey);
                b.Doc.Delete(existingArea.Id);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                DeleteOwnedAreaBoundaryLines(b.Doc, syncKey);
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            if (selectedIdx < 0)
            {
                var availableSchemes = candidateSchemeNames
                    .Where(s => !string.IsNullOrWhiteSpace(s))
                    .Distinct(StringComparer.OrdinalIgnoreCase)
                    .ToList();
                bool schemeSpecified = !string.IsNullOrEmpty(requestedScheme);
                string message = schemeSpecified
                    ? $"No AreaPlan view exists on level '{level.Name}' for area_scheme '{requestedScheme}' to place area '{syncKey}'."
                    : $"No AreaPlan view exists on level '{level.Name}' to place area '{syncKey}'.";
                string availText = availableSchemes.Count > 0
                    ? $" Available AreaSchemes on this level: {string.Join(", ", availableSchemes)}."
                    : string.Empty;
                string hint = schemeSpecified
                    ? $"Create an Area Plan view for scheme '{requestedScheme}' on level '{level.Name}' in Revit (Architecture -> Room & Area -> Area Plan) before applying kind='area' elements.{availText}"
                    : $"Create an Area Plan view for level '{level.Name}' in Revit (Architecture -> Room & Area -> Area Plan) before applying kind='area' elements on this level.";
                var ctx = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["level"] = level.Name
                };
                if (schemeSpecified)
                {
                    ctx["area_scheme"] = requestedScheme;
                    ctx["available_area_schemes"] = availableSchemes.Cast<object>().ToList();
                }

                throw new BimmuxException(
                    "MISSING_AREA_PLAN",
                    message,
                    hint: hint,
                    retryable: false,
                    syncKey: syncKey,
                    field: schemeSpecified ? "area_scheme" : "level",
                    context: ctx);
            }

            var areaPlan = areaPlansOnLevel[selectedIdx];
            SyncAreaBoundaryLines(b, areaPlan, el, syncKey);

            var created = b.Doc.Create.NewArea(areaPlan, new UV(pt.X, pt.Y));
            if (created == null)
                throw new InvalidOperationException($"Revit returned null creating Area '{syncKey}' on AreaPlan '{areaPlan.Name}'.");

            if (!string.IsNullOrEmpty(name))
                created.Name = name;
            if (!string.IsNullOrEmpty(number))
                created.Number = number;

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private static IList<CurveLoop> BuildLoopsWithOpenings(BimBuildContext b, Dictionary<string, object> el)
        {
            var loops = new List<CurveLoop>
            {
                GeometryConverter.ToRevitCurveLoop(GeometryConverter.GetList(el, "boundary"), b.Ctx, b.ShortCurveTol)
            };

            if (el.TryGetValue("openings", out var opObj) && opObj is IList<object> openings)
            {
                foreach (var op in openings)
                {
                    if (op is IList<object> opLoop)
                        loops.Add(GeometryConverter.ToRevitCurveLoop(opLoop, b.Ctx, b.ShortCurveTol));
                }
            }
            return loops;
        }

        private static XYZ ResolveSpatialLocation(BimBuildContext b, Dictionary<string, object> el, string kindLabel)
        {
            if (el.TryGetValue("location", out var locObj) && locObj is IList<object> locList && locList.Count == 3)
                return b.Ctx.ToRevitXyz(locList);

            if (el.TryGetValue("boundary", out var bndObj) && bndObj is IList<object> rawBoundary && rawBoundary.Count > 0)
            {
                var loop = GeometryConverter.ToRevitCurveLoop(rawBoundary, b.Ctx, b.ShortCurveTol);
                double sumX = 0.0, sumY = 0.0, sumZ = 0.0;
                int count = 0;
                foreach (var c in loop)
                {
                    var p = c.GetEndPoint(0);
                    sumX += p.X;
                    sumY += p.Y;
                    sumZ += p.Z;
                    count++;
                }
                if (count > 0)
                    return new XYZ(sumX / count, sumY / count, sumZ / count);
            }

            throw new ArgumentException($"{kindLabel} requires 'location' [x, y, z] (or 'boundary' curve loop).");
        }

        private static bool CurvesMatch(Curve a, Curve b)
        {
            if (a == null || b == null) return false;
            double tol = 1e-4;
            return a.GetEndPoint(0).DistanceTo(b.GetEndPoint(0)) < tol
                && a.GetEndPoint(1).DistanceTo(b.GetEndPoint(1)) < tol
                && a.Evaluate(0.5, true).DistanceTo(b.Evaluate(0.5, true)) < tol;
        }

        private static int? MapWallLocationLine(string locLine)
        {
            switch (locLine.Trim().ToLowerInvariant())
            {
                case "wall_centerline": return (int)WallLocationLine.WallCenterline;
                case "core_centerline": return (int)WallLocationLine.CoreCenterline;
                case "finish_face_exterior": return (int)WallLocationLine.FinishFaceExterior;
                case "finish_face_interior": return (int)WallLocationLine.FinishFaceInterior;
                case "core_face_exterior": return (int)WallLocationLine.CoreExterior;
                case "core_face_interior": return (int)WallLocationLine.CoreInterior;
                default: return null;
            }
        }
    }
}
