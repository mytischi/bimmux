using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Architecture datum builders: levels, grids, and named datum adoption/conflict handling.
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

        [ThreadStatic]
        private static bool _keepExistingLevelsActive;

        private sealed class KeepExistingLevelsScope : IDisposable
        {
            private readonly bool _previous;
            private bool _disposed;

            public KeepExistingLevelsScope(bool active)
            {
                _previous = _keepExistingLevelsActive;
                _keepExistingLevelsActive = active;
            }

            public void Dispose()
            {
                if (_disposed) return;
                _disposed = true;
                _keepExistingLevelsActive = _previous;
            }
        }

        internal static IDisposable EnterKeepExistingLevelsScope(bool keepExistingLevels)
        {
            return new KeepExistingLevelsScope(keepExistingLevels);
        }

        /// <summary>
        /// Belt-and-suspenders Copy/Monitor detection on a Revit <see cref="Level"/> (ARC-249):
        /// checks both <c>IsMonitoringLinkElement()</c> and <c>GetMonitoredLinkElementIds().Count &gt; 0</c>.
        /// </summary>
        internal static bool IsMonitoredLevel(Level lvl, out List<long> monitoredLinkIds)
        {
            monitoredLinkIds = new List<long>();
            if (lvl == null || !lvl.IsValidObject)
                return false;

            bool isMonitoring = false;
            try { isMonitoring = lvl.IsMonitoringLinkElement(); } catch { }
            try
            {
                var ids = lvl.GetMonitoredLinkElementIds();
                if (ids != null)
                {
                    foreach (var id in ids)
                    {
                        if (id != null && id != ElementId.InvalidElementId)
                            monitoredLinkIds.Add(id.Value);
                    }
                }
            }
            catch { }
            return isMonitoring || monitoredLinkIds.Count > 0;
        }

        private static void SetLevelInternalElevation(
            BimBuildContext b,
            Level lvl,
            double targetInternalZFt,
            string syncKey,
            bool isExistingLevel = false)
        {
            if (lvl == null) return;
            double curProjZ = lvl.ProjectElevation;
            if (isExistingLevel)
            {
                double irElevMm = targetInternalZFt * 304.8;
                double revitElevMm = curProjZ * 304.8;
                double deltaMm = irElevMm - revitElevMm;
                bool isMonitored = IsMonitoredLevel(lvl, out var monitoredLinkIds);
                if (BaselineDiffHelper.ShouldProtectMonitoredLevelElevation(isMonitored, monitoredLinkIds.Count, deltaMm))
                {
                    b.Warnings.Add(BaselineDiffHelper.BuildMonitoredLevelProtectedWarning(
                        syncKey,
                        lvl.Name ?? string.Empty,
                        lvl.Id.Value,
                        irElevMm,
                        revitElevMm,
                        monitoredLinkIds,
                        compensatedByKeepExistingLevels: _keepExistingLevelsActive));
                    return;
                }
                if (_keepExistingLevelsActive)
                {
                    return;
                }
            }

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
                SetLevelInternalElevation(b, existingLvl, elevFt, syncKey, isExistingLevel: true);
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
                double elevDiffMm = _keepExistingLevelsActive ? 0.0 : (elevFt - namedLvl.ProjectElevation) * 304.8;
                string decision = ClassifyNamedLevelAdoption(
                    hasNamedLevel: true,
                    namedLevelTracked: existingTrack != null,
                    trackedSourceId: existingTrack?.SourceId,
                    currentSourceId: b.SourceId,
                    elevationDiffMm: elevDiffMm);
                if (decision == "conflict")
                    throw LevelNameConflict(namedLvl, name, syncKey);
                SetLevelInternalElevation(b, namedLvl, elevFt, syncKey, isExistingLevel: true);
                if (createView)
                    EnsureFloorPlanViewForLevel(b, namedLvl, syncKey);
                return new BimApplyItemResult { Element = namedLvl, Action = "adopted" };
            }

            var created = Level.Create(b.Doc, elevFt);
            b.Doc.Regenerate();
            // Adjust if the default LevelType uses a non-zero Project Base Point / Survey Point elevation base
            SetLevelInternalElevation(b, created, elevFt, syncKey, isExistingLevel: false);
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
            public bool MonitoredProtected;
            public List<long> MonitoredLinkIds;
            public double? IrElevationMm;
            public double? RevitElevationMm;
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
            string sourceId = "",
            bool keepExistingLevels = false)
        {
            string name = JsonCodec.GetString(el, "name")?.Trim();
            if (string.IsNullOrEmpty(name))
                return new NamedDatumPlan { Action = "create" };

            if (kind == "level" && levelsByName.TryGetValue(name, out var lvl))
            {
                var existingTrack = ElementTracker.TryRead(lvl);
                double irElevMm = (ctx.ToFeet(GetDouble(el, "elevation", 0.0)) + ctx.OriginFeet.Z) * 304.8;
                double revitElevMm = lvl.ProjectElevation * 304.8;
                double moveMm = irElevMm - revitElevMm;
                bool isMonitored = IsMonitoredLevel(lvl, out var monitoredLinkIds);
                bool monitoredProtected = BaselineDiffHelper.ShouldProtectMonitoredLevelElevation(
                    isMonitored,
                    monitoredLinkIds.Count,
                    moveMm);
                string decision = ClassifyNamedLevelAdoption(
                    hasNamedLevel: true,
                    namedLevelTracked: existingTrack != null,
                    trackedSourceId: existingTrack?.SourceId,
                    currentSourceId: sourceId,
                    elevationDiffMm: keepExistingLevels ? 0.0 : moveMm);
                double? reportedMoveMm = (!keepExistingLevels && !monitoredProtected && decision == "adopt" && Math.Abs(moveMm) > 0.5)
                    ? Math.Round(moveMm, 1)
                    : (double?)null;
                return new NamedDatumPlan
                {
                    Action = decision,
                    ElementId = lvl.Id.Value,
                    MoveMm = reportedMoveMm,
                    Conflict = decision == "conflict" ? LevelNameConflict(lvl, name, syncKey) : null,
                    MonitoredProtected = monitoredProtected,
                    MonitoredLinkIds = monitoredLinkIds,
                    IrElevationMm = irElevMm,
                    RevitElevationMm = revitElevMm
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

                WarnIfHostedAnnotationsWillBeLost(b, existingGrid, syncKey);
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

        private static bool CurvesMatch(Curve a, Curve b)
        {
            if (a == null || b == null) return false;
            double tol = 1e-4;
            return a.GetEndPoint(0).DistanceTo(b.GetEndPoint(0)) < tol
                && a.GetEndPoint(1).DistanceTo(b.GetEndPoint(1)) < tol
                && a.Evaluate(0.5, true).DistanceTo(b.Evaluate(0.5, true)) < tol;
        }
    }
}
