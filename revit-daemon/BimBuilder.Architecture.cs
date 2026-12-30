using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed per-edge roof slope resolution, geometric boundary-curve matching,
    /// and pull summarization (shared between <see cref="BimBuilder"/> and <see cref="SyncEngine"/>).
    /// </summary>
    internal readonly struct RoofEdgeSlope
    {
        public bool DefinesSlope { get; }
        public double SlopeDeg { get; }
        public double SlopeTan => DefinesSlope ? Math.Tan(SlopeDeg * Math.PI / 180.0) : 0.0;

        public RoofEdgeSlope(bool definesSlope, double slopeDeg)
        {
            if (definesSlope && !double.IsNaN(slopeDeg) && !double.IsInfinity(slopeDeg) && slopeDeg > 1e-6 && slopeDeg < 89.9)
            {
                DefinesSlope = true;
                SlopeDeg = slopeDeg;
            }
            else
            {
                DefinesSlope = false;
                SlopeDeg = 0.0;
            }
        }

        public static RoofEdgeSlope Gable => new RoofEdgeSlope(false, 0.0);
    }

    internal readonly struct RoofEdgeSegment2d
    {
        public double MidX { get; }
        public double MidY { get; }
        public double DirX { get; }
        public double DirY { get; }
        public double Length { get; }

        public RoofEdgeSegment2d(double midX, double midY, double dirX, double dirY, double length)
        {
            MidX = midX;
            MidY = midY;
            double norm = Math.Sqrt(dirX * dirX + dirY * dirY);
            if (norm > 1e-9)
            {
                DirX = dirX / norm;
                DirY = dirY / norm;
            }
            else
            {
                DirX = 0.0;
                DirY = 0.0;
            }
            Length = length;
        }

        public static RoofEdgeSegment2d FromEndpoints(double x0, double y0, double x1, double y1)
        {
            double dx = x1 - x0;
            double dy = y1 - y0;
            double len = Math.Sqrt(dx * dx + dy * dy);
            return new RoofEdgeSegment2d(0.5 * (x0 + x1), 0.5 * (y0 + y1), dx, dy, len);
        }
    }

    internal static class RoofSlopeHelper
    {
        private static double? TryReadDouble(Dictionary<string, object> dict, string key)
        {
            if (dict == null || !dict.TryGetValue(key, out var raw) || raw == null)
                return null;
            if (raw is double d)
                return (double.IsNaN(d) || double.IsInfinity(d)) ? (double?)null : d;
            if (raw is float f)
                return (float.IsNaN(f) || float.IsInfinity(f)) ? (double?)null : (double)f;
            if (raw is int i) return (double)i;
            if (raw is long l) return (double)l;
            if (raw is decimal dec) return (double)dec;
            if (double.TryParse(raw.ToString(), System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out var parsed)
                && !double.IsNaN(parsed) && !double.IsInfinity(parsed))
                return parsed;
            return null;
        }

        private static bool TryReadBool(Dictionary<string, object> dict, string key, out bool value)
        {
            value = false;
            if (dict == null || !dict.TryGetValue(key, out var raw) || raw == null)
                return false;
            if (raw is bool b)
            {
                value = b;
                return true;
            }
            if (bool.TryParse(raw.ToString(), out var parsed))
            {
                value = parsed;
                return true;
            }
            return false;
        }

        /// <summary>
        /// Resolve per-edge <see cref="RoofEdgeSlope"/> entries from IR <c>edge_slopes</c>
        /// with backward-compatible fallback to scalar <c>slope_deg</c>.
        /// </summary>
        internal static List<RoofEdgeSlope> ResolveEdgeSlopes(Dictionary<string, object> el, int edgeCount)
        {
            var result = new List<RoofEdgeSlope>(Math.Max(edgeCount, 0));
            if (edgeCount <= 0)
                return result;

            double? scalarDeg = TryReadDouble(el, "slope_deg");
            var scalarFallback = (scalarDeg.HasValue && scalarDeg.Value > 1e-6 && scalarDeg.Value < 89.9)
                ? new RoofEdgeSlope(true, scalarDeg.Value)
                : RoofEdgeSlope.Gable;

            IList<object> rawEdgeSlopes = null;
            if (el != null && el.TryGetValue("edge_slopes", out var esObj) && esObj is IList<object> list && list.Count > 0)
                rawEdgeSlopes = list;

            for (int i = 0; i < edgeCount; i++)
            {
                if (rawEdgeSlopes != null && i < rawEdgeSlopes.Count && rawEdgeSlopes[i] is Dictionary<string, object> item)
                {
                    bool defines = TryReadBool(item, "defines_slope", out var parsedDefines) && parsedDefines;
                    if (!defines)
                    {
                        result.Add(RoofEdgeSlope.Gable);
                        continue;
                    }
                    double? edgeDeg = TryReadDouble(item, "slope_deg") ?? scalarDeg;
                    if (edgeDeg.HasValue && edgeDeg.Value > 1e-6 && edgeDeg.Value < 89.9)
                        result.Add(new RoofEdgeSlope(true, edgeDeg.Value));
                    else
                        result.Add(RoofEdgeSlope.Gable);
                }
                else
                {
                    result.Add(scalarFallback);
                }
            }

            return result;
        }

        /// <summary>
        /// Match created/observed curves back to target boundary edges geometrically by midpoint
        /// distance and undirected tangent alignment (one-to-one greedy best match), falling back
        /// to index order if geometry is unavailable or degenerate.
        /// </summary>
        internal static int[] MatchCurvesToBoundaryEdges(
            IReadOnlyList<RoofEdgeSegment2d> sourceCurves,
            IReadOnlyList<RoofEdgeSegment2d> targetEdges,
            double midpointTolerance = 0.05)
        {
            int srcCount = sourceCurves?.Count ?? 0;
            int tgtCount = targetEdges?.Count ?? 0;
            var matches = new int[srcCount];
            for (int i = 0; i < srcCount; i++)
                matches[i] = -1;

            if (srcCount == 0 || tgtCount == 0)
                return matches;

            var candidates = new List<(double Score, int SrcIdx, int TgtIdx)>();
            for (int s = 0; s < srcCount; s++)
            {
                var sc = sourceCurves[s];
                for (int t = 0; t < tgtCount; t++)
                {
                    var te = targetEdges[t];
                    double dx = sc.MidX - te.MidX;
                    double dy = sc.MidY - te.MidY;
                    double midDist = Math.Sqrt(dx * dx + dy * dy);
                    if (midDist > midpointTolerance)
                        continue;

                    double absDot = 1.0;
                    if (sc.Length > 1e-6 && te.Length > 1e-6)
                    {
                        absDot = Math.Abs(sc.DirX * te.DirX + sc.DirY * te.DirY);
                        if (absDot < 0.85)
                            continue;
                    }

                    double lenDiff = Math.Abs(sc.Length - te.Length);
                    double score = midDist + (1.0 - absDot) * 1.0 + lenDiff * 0.1;
                    candidates.Add((score, s, t));
                }
            }

            candidates.Sort((a, b) => a.Score.CompareTo(b.Score));
            var usedTgt = new bool[tgtCount];
            foreach (var cand in candidates)
            {
                if (matches[cand.SrcIdx] == -1 && !usedTgt[cand.TgtIdx])
                {
                    matches[cand.SrcIdx] = cand.TgtIdx;
                    usedTgt[cand.TgtIdx] = true;
                }
            }

            // Fallback for any unmatched source curve: prefer same index if unused, else nearest unused.
            for (int s = 0; s < srcCount; s++)
            {
                if (matches[s] != -1) continue;
                if (s < tgtCount && !usedTgt[s])
                {
                    matches[s] = s;
                    usedTgt[s] = true;
                    continue;
                }
                int bestT = -1;
                double bestDist = double.PositiveInfinity;
                var sc = sourceCurves[s];
                for (int t = 0; t < tgtCount; t++)
                {
                    if (usedTgt[t]) continue;
                    double dx = sc.MidX - targetEdges[t].MidX;
                    double dy = sc.MidY - targetEdges[t].MidY;
                    double d = Math.Sqrt(dx * dx + dy * dy);
                    if (d < bestDist)
                    {
                        bestDist = d;
                        bestT = t;
                    }
                }
                if (bestT >= 0)
                {
                    matches[s] = bestT;
                    usedTgt[bestT] = true;
                }
                else
                {
                    matches[s] = s % tgtCount;
                }
            }

            return matches;
        }

        /// <summary>
        /// Summarize pulled per-edge roof slopes (in boundary edge order) into optional scalar
        /// <c>slope_deg</c> and optional <c>edge_slopes</c> array.
        /// Emits <c>edge_slopes</c> whenever edges differ or any edge has <c>defines_slope == false</c>
        /// alongside sloped edges.
        /// </summary>
        internal static (double? ScalarSlopeDeg, List<Dictionary<string, object>> EdgeSlopesField) SummarizePulledEdgeSlopes(
            IReadOnlyList<RoofEdgeSlope> orderedEdges)
        {
            if (orderedEdges == null || orderedEdges.Count == 0)
                return (null, null);

            var definingSlopes = new List<double>();
            bool hasNonSloping = false;
            foreach (var edge in orderedEdges)
            {
                if (edge.DefinesSlope && edge.SlopeDeg > 1e-6)
                    definingSlopes.Add(Math.Round(edge.SlopeDeg, 3));
                else
                    hasNonSloping = true;
            }

            if (definingSlopes.Count == 0)
                return (null, null);

            double firstDeg = definingSlopes[0];
            bool slopesDiffer = false;
            for (int i = 1; i < definingSlopes.Count; i++)
            {
                if (Math.Abs(definingSlopes[i] - firstDeg) > 1e-3)
                {
                    slopesDiffer = true;
                    break;
                }
            }

            if (!hasNonSloping && !slopesDiffer)
                return (firstDeg, null);

            var list = new List<Dictionary<string, object>>(orderedEdges.Count);
            foreach (var edge in orderedEdges)
            {
                if (edge.DefinesSlope && edge.SlopeDeg > 1e-6)
                {
                    list.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["defines_slope"] = true,
                        ["slope_deg"] = Math.Round(edge.SlopeDeg, 3)
                    });
                }
                else
                {
                    list.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["defines_slope"] = false
                    });
                }
            }

            return (firstDeg, list);
        }
    }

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
                var profilePointsFt = SampleCurveLoopPointsFt(profileCurves);
                var irCenterlineLine = TryResolveProfileWallCenterline(el, profilePointsFt, b.Ctx, b.ShortCurveTol);
                var constraintTargets = ComputeProfileWallConstraintTargetsForRevit(
                    profilePointsFt,
                    baseLevel.ProjectElevation,
                    el,
                    b.Ctx);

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
                        // Resolve target join flags from the pre-edit wall and disallow requested ends BEFORE
                        // SketchEditScope commits, so Revit cannot auto-join/elongate the wall during sketch edit.
                        bool curJoin0 = WallUtils.IsWallJoinAllowedAtEnd(oldProfileWall, 0);
                        bool curJoin1 = WallUtils.IsWallJoinAllowedAtEnd(oldProfileWall, 1);
                        var (targetJoin0, targetJoin1) = ProfileWallHelper.ResolveProfileWallJoinEnds(el, curJoin0, curJoin1);
                        if (!targetJoin0) WallUtils.DisallowWallJoinAtEnd(oldProfileWall, 0);
                        if (!targetJoin1) WallUtils.DisallowWallJoinAtEnd(oldProfileWall, 1);

                        // Normalize constraints before editing the profile sketch so a stale top constraint
                        // cannot clip or reject the updated profile geometry inside SketchEditScope.
                        ApplyProfileWallConstraints(b, oldProfileWall, baseLevelId, constraintTargets);

                        bool sketchOk = b.TxContext.RunOutsideTransaction(() =>
                            TryUpdateSketchInPlace(b.Doc, wallSketchId, new List<CurveLoop> { profileLoop }, syncKey, b.Warnings));

                        if (sketchOk)
                        {
                            var updatedWall = b.Doc.GetElement(oldWallId) as Wall;
                            if (updatedWall != null && updatedWall.IsValidObject)
                            {
                                if (updatedWall.GetTypeId() != wallTypeId)
                                    updatedWall.ChangeTypeId(wallTypeId);
                                ApplyProfileWallJoinEndsAndRestoreCenterline(
                                    b, updatedWall, targetJoin0, targetJoin1, irCenterlineLine, syncKey);
                                ApplyProfileWallConstraints(b, updatedWall, baseLevelId, constraintTargets);
                                var structParamProf = updatedWall.get_Parameter(BuiltInParameter.WALL_STRUCTURAL_SIGNIFICANT);
                                if (structParamProf != null && !structParamProf.IsReadOnly)
                                    structParamProf.Set(structural ? 1 : 0);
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
                                RoomBoundingHelper.TryApplyToElement(updatedWall, el);
                                VerifyProfileWallBboxAndWarn(b, updatedWall, profilePointsFt, irCenterlineLine, syncKey);
                                return new BimApplyItemResult { Element = updatedWall, Action = "updated_in_place" };
                            }
                        }
                    }

                    if (b.Doc.GetElement(oldWallId) != null)
                    {
                        WarnIfHostedAnnotationsWillBeLost(b, oldWallId, syncKey);
                        b.Doc.Delete(oldWallId);
                    }
                    recreated = true;
                }

                var (createJoin0, createJoin1) = ProfileWallHelper.ResolveProfileWallJoinEnds(el, null, null);
                var profileWall = Wall.Create(b.Doc, profileCurves, wallTypeId, baseLevelId, structural);
                ApplyProfileWallJoinEndsAndRestoreCenterline(
                    b, profileWall, createJoin0, createJoin1, irCenterlineLine, syncKey);
                ApplyProfileWallConstraints(b, profileWall, baseLevelId, constraintTargets);

                if (profileWall.Flipped != flipped)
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

                RoomBoundingHelper.TryApplyToElement(profileWall, el);
                VerifyProfileWallBboxAndWarn(b, profileWall, profilePointsFt, irCenterlineLine, syncKey);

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
                    WarnIfHostedAnnotationsWillBeLost(b, existingWallRec, syncKey);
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

            RoomBoundingHelper.TryApplyToElement(wall, el);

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

        private static List<XYZ> SampleCurveLoopPointsFt(IList<Curve> curves)
        {
            var pts = new List<XYZ>();
            if (curves == null)
                return pts;

            foreach (var c in curves)
            {
                if (c == null) continue;
                IList<XYZ> tess = null;
                try { tess = c.Tessellate(); } catch { }
                if (tess != null && tess.Count > 0)
                {
                    for (int i = 0; i < tess.Count; i++)
                        pts.Add(tess[i]);
                }
                else
                {
                    pts.Add(c.GetEndPoint(0));
                    pts.Add(c.GetEndPoint(1));
                }
            }

            return pts;
        }

        private static Line TryResolveProfileWallCenterline(
            Dictionary<string, object> el,
            IList<XYZ> profilePointsFt,
            CoordContext ctx,
            double shortCurveTol)
        {
            if (el != null && el.TryGetValue("curve", out var rawCurveObj) && rawCurveObj is Dictionary<string, object> curveDict)
            {
                string curveType = (JsonCodec.GetString(curveDict, "type", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                if (curveType == "line")
                {
                    try
                    {
                        if (GeometryConverter.ToRevitCurve(curveDict, ctx, shortCurveTol) is Line explicitLine)
                            return explicitLine;
                    }
                    catch { }
                }
            }

            if (profilePointsFt == null || profilePointsFt.Count < 2)
                return null;

            double minZFt = double.PositiveInfinity;
            var ptsMm = new List<Point3Mm>(profilePointsFt.Count);
            for (int i = 0; i < profilePointsFt.Count; i++)
            {
                var p = profilePointsFt[i];
                if (p.Z < minZFt) minZFt = p.Z;
                ptsMm.Add(new Point3Mm(
                    p.X * ProfileWallHelper.MmPerFoot,
                    p.Y * ProfileWallHelper.MmPerFoot,
                    p.Z * ProfileWallHelper.MmPerFoot));
            }

            if (double.IsInfinity(minZFt))
                return null;

            if (!ProfileWallHelper.TryDeriveProfileCenterlineXyMm(ptsMm, out var startMm, out var endMm))
                return null;

            var p0 = new XYZ(startMm.X / ProfileWallHelper.MmPerFoot, startMm.Y / ProfileWallHelper.MmPerFoot, minZFt);
            var p1 = new XYZ(endMm.X / ProfileWallHelper.MmPerFoot, endMm.Y / ProfileWallHelper.MmPerFoot, minZFt);
            if (p0.DistanceTo(p1) <= shortCurveTol)
                return null;

            try { return Line.CreateBound(p0, p1); }
            catch { return null; }
        }

        private static ProfileWallConstraintTargets ComputeProfileWallConstraintTargetsForRevit(
            IList<XYZ> profilePointsFt,
            double levelElevFt,
            Dictionary<string, object> el,
            CoordContext ctx)
        {
            double? explicitBaseOffsetMm = null;
            if (el != null && el.TryGetValue("base_offset", out var boRaw) && ProfileWallHelper.TryToDouble(boRaw, out double boVal))
                explicitBaseOffsetMm = ctx.ToFeet(boVal) * ProfileWallHelper.MmPerFoot;

            double? explicitHeightMm = null;
            if (el != null && el.TryGetValue("height", out var hRaw) && ProfileWallHelper.TryToDouble(hRaw, out double hVal))
                explicitHeightMm = ctx.ToFeet(hVal) * ProfileWallHelper.MmPerFoot;

            var ptsMm = new List<Point3Mm>(profilePointsFt?.Count ?? 0);
            if (profilePointsFt != null)
            {
                for (int i = 0; i < profilePointsFt.Count; i++)
                {
                    var p = profilePointsFt[i];
                    ptsMm.Add(new Point3Mm(
                        p.X * ProfileWallHelper.MmPerFoot,
                        p.Y * ProfileWallHelper.MmPerFoot,
                        p.Z * ProfileWallHelper.MmPerFoot));
                }
            }

            return ProfileWallHelper.ComputeProfileWallConstraintTargets(
                ptsMm,
                levelElevFt * ProfileWallHelper.MmPerFoot,
                explicitBaseOffsetMm,
                explicitHeightMm);
        }

        private static void ApplyProfileWallConstraints(
            BimBuildContext b,
            Wall wall,
            ElementId baseLevelId,
            ProfileWallConstraintTargets targets)
        {
            // 1. Clear WALL_HEIGHT_TYPE to ElementId.InvalidElementId FIRST (unconnected), so raising
            //    WALL_BASE_CONSTRAINT to a level at or above a stale top constraint never triggers
            //    a transient Base >= Top rejection in Revit.
            var topConstraintParam = wall.get_Parameter(BuiltInParameter.WALL_HEIGHT_TYPE);
            if (targets.ClearTopConstraint && topConstraintParam != null && !topConstraintParam.IsReadOnly &&
                topConstraintParam.AsElementId() != ElementId.InvalidElementId)
            {
                topConstraintParam.Set(ElementId.InvalidElementId);
            }

            // 2. Set WALL_BASE_CONSTRAINT to level.Id (if different)
            var baseConstraintParam = wall.get_Parameter(BuiltInParameter.WALL_BASE_CONSTRAINT);
            if (baseConstraintParam != null && !baseConstraintParam.IsReadOnly && baseConstraintParam.AsElementId() != baseLevelId)
                baseConstraintParam.Set(baseLevelId);

            // 3. Set WALL_BASE_OFFSET to baseOffsetFt
            var baseOffsetParam = wall.get_Parameter(BuiltInParameter.WALL_BASE_OFFSET);
            if (baseOffsetParam != null && !baseOffsetParam.IsReadOnly &&
                Math.Abs(baseOffsetParam.AsDouble() - targets.BaseOffsetFt) > 1e-6)
            {
                baseOffsetParam.Set(targets.BaseOffsetFt);
            }

            // 4. Regenerate before applying unconnected height
            b.Doc.Regenerate();

            // 5. Set WALL_USER_HEIGHT_PARAM to heightFt (when positive and not read-only)
            if (targets.HeightFt > 1e-4)
            {
                var heightParam = wall.get_Parameter(BuiltInParameter.WALL_USER_HEIGHT_PARAM);
                if (heightParam != null && !heightParam.IsReadOnly &&
                    Math.Abs(heightParam.AsDouble() - targets.HeightFt) > 1e-6)
                {
                    heightParam.Set(targets.HeightFt);
                }
            }

            // 6. Regenerate after height update
            b.Doc.Regenerate();
        }

        private static void ApplyProfileWallJoinEndsAndRestoreCenterline(
            BimBuildContext b,
            Wall wall,
            bool targetJoin0,
            bool targetJoin1,
            Line irCenterlineLine,
            string syncKey)
        {
            if (!targetJoin0) WallUtils.DisallowWallJoinAtEnd(wall, 0);
            if (!targetJoin1) WallUtils.DisallowWallJoinAtEnd(wall, 1);

            b.Doc.Regenerate();

            if (irCenterlineLine != null && (!targetJoin0 || !targetJoin1) &&
                wall.Location is LocationCurve lc && lc.Curve is Line actLine)
            {
                var exp0 = irCenterlineLine.GetEndPoint(0);
                var exp1 = irCenterlineLine.GetEndPoint(1);
                var act0 = actLine.GetEndPoint(0);
                var act1 = actLine.GetEndPoint(1);

                var drift = ProfileWallHelper.DoesLocationCurveDrift(
                    (exp0.X * ProfileWallHelper.MmPerFoot, exp0.Y * ProfileWallHelper.MmPerFoot),
                    (exp1.X * ProfileWallHelper.MmPerFoot, exp1.Y * ProfileWallHelper.MmPerFoot),
                    (act0.X * ProfileWallHelper.MmPerFoot, act0.Y * ProfileWallHelper.MmPerFoot),
                    (act1.X * ProfileWallHelper.MmPerFoot, act1.Y * ProfileWallHelper.MmPerFoot),
                    toleranceMm: ProfileWallHelper.DefaultLocationCurveDriftToleranceMm);

                if (drift.Drifted)
                {
                    double zFt = act0.Z;
                    var p0 = new XYZ(exp0.X, exp0.Y, zFt);
                    var p1 = new XYZ(exp1.X, exp1.Y, zFt);
                    if (p0.DistanceTo(p1) > b.ShortCurveTol)
                    {
                        var restored = drift.IsReversed
                            ? Line.CreateBound(p1, p0)
                            : Line.CreateBound(p0, p1);
                        try
                        {
                            lc.Curve = restored;
                            b.Doc.Regenerate();
                        }
                        catch (Exception ex)
                        {
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "profile_wall_verify",
                                ["severity"] = "warning",
                                ["code"] = "PROFILE_WALL_CENTERLINE_RESTORE_FAILED",
                                ["sync_key"] = syncKey,
                                ["max_drift_mm"] = Math.Round(drift.MaxDriftMm, 2),
                                ["message"] = $"Profiled wall '{syncKey}' (id={wall.Id.Value}) LocationCurve drifted {drift.MaxDriftMm:F1}mm and centerline restoration failed: {ex.Message}"
                            });
                        }
                    }
                }
            }

            bool reallowed = false;
            if (targetJoin0 && !WallUtils.IsWallJoinAllowedAtEnd(wall, 0))
            {
                WallUtils.AllowWallJoinAtEnd(wall, 0);
                reallowed = true;
            }
            if (targetJoin1 && !WallUtils.IsWallJoinAllowedAtEnd(wall, 1))
            {
                WallUtils.AllowWallJoinAtEnd(wall, 1);
                reallowed = true;
            }
            if (reallowed)
                b.Doc.Regenerate();
        }

        private static double? TryReadActualProfileSketchLengthMm(Document doc, Wall wall, (double Ux, double Uy) axisDir)
        {
            if (doc != null && wall != null)
            {
                try
                {
                    var sketchId = wall.SketchId;
                    if (sketchId != null && sketchId != ElementId.InvalidElementId && doc.GetElement(sketchId) is Sketch sketch)
                    {
                        double minProj = double.PositiveInfinity;
                        double maxProj = double.NegativeInfinity;
                        var profileArr = sketch.Profile;
                        if (profileArr != null)
                        {
                            foreach (CurveArray arr in profileArr)
                            {
                                if (arr == null) continue;
                                foreach (Curve c in arr)
                                {
                                    if (c == null) continue;
                                    IList<XYZ> pts = null;
                                    try { pts = c.Tessellate(); } catch { }
                                    if (pts == null || pts.Count == 0)
                                        pts = new List<XYZ> { c.GetEndPoint(0), c.GetEndPoint(1) };

                                    for (int i = 0; i < pts.Count; i++)
                                    {
                                        double proj = pts[i].X * axisDir.Ux + pts[i].Y * axisDir.Uy;
                                        if (proj < minProj) minProj = proj;
                                        if (proj > maxProj) maxProj = proj;
                                    }
                                }
                            }
                        }

                        if (!double.IsInfinity(minProj) && !double.IsInfinity(maxProj) && maxProj > minProj)
                            return (maxProj - minProj) * ProfileWallHelper.MmPerFoot;
                    }
                }
                catch { }

                try
                {
                    if (wall.Location is LocationCurve lc && lc.Curve != null)
                        return lc.Curve.Length * ProfileWallHelper.MmPerFoot;
                }
                catch { }
            }

            return null;
        }

        private static void VerifyProfileWallBboxAndWarn(
            BimBuildContext b,
            Wall wall,
            IList<XYZ> profilePointsFt,
            Line irCenterlineLine,
            string syncKey,
            double toleranceMm = ProfileWallHelper.DefaultBboxToleranceMm)
        {
            if (b == null || wall == null || profilePointsFt == null || profilePointsFt.Count == 0)
                return;

            b.Doc.Regenerate();
            var bb = wall.get_BoundingBox(null);
            if (bb == null)
                return;

            // Subtract OriginFeet when unrotated so warning coordinates match IR mm;
            // when rotated, compare directly in Revit internal AABB axes.
            var originShift = Math.Abs(b.Ctx.RotationRad) <= 1e-9 ? b.Ctx.OriginFeet : XYZ.Zero;
            var ptsMm = new List<Point3Mm>(profilePointsFt.Count);
            for (int i = 0; i < profilePointsFt.Count; i++)
            {
                var p = profilePointsFt[i];
                ptsMm.Add(new Point3Mm(
                    (p.X - originShift.X) * ProfileWallHelper.MmPerFoot,
                    (p.Y - originShift.Y) * ProfileWallHelper.MmPerFoot,
                    (p.Z - originShift.Z) * ProfileWallHelper.MmPerFoot));
            }

            (double X, double Y)? axisStartMm = null;
            (double X, double Y)? axisEndMm = null;
            if (irCenterlineLine != null)
            {
                var s = irCenterlineLine.GetEndPoint(0);
                var e = irCenterlineLine.GetEndPoint(1);
                axisStartMm = ((s.X - originShift.X) * ProfileWallHelper.MmPerFoot, (s.Y - originShift.Y) * ProfileWallHelper.MmPerFoot);
                axisEndMm = ((e.X - originShift.X) * ProfileWallHelper.MmPerFoot, (e.Y - originShift.Y) * ProfileWallHelper.MmPerFoot);
            }

            double wallWidthFt = (!double.IsNaN(wall.Width) && !double.IsInfinity(wall.Width) && wall.Width > 1e-6)
                ? wall.Width
                : 0.0;
            double wallThicknessMm = wallWidthFt * ProfileWallHelper.MmPerFoot;

            var expectedBbox = ProfileWallHelper.ComputeExpectedProfileBboxMm(
                ptsMm,
                wallThicknessMm,
                axisStartMm,
                axisEndMm);

            var actualBbox = new ProfileWallBboxMm(
                minX: (bb.Min.X - originShift.X) * ProfileWallHelper.MmPerFoot,
                minY: (bb.Min.Y - originShift.Y) * ProfileWallHelper.MmPerFoot,
                minZ: (bb.Min.Z - originShift.Z) * ProfileWallHelper.MmPerFoot,
                maxX: (bb.Max.X - originShift.X) * ProfileWallHelper.MmPerFoot,
                maxY: (bb.Max.Y - originShift.Y) * ProfileWallHelper.MmPerFoot,
                maxZ: (bb.Max.Z - originShift.Z) * ProfileWallHelper.MmPerFoot);

            var axisDir = ProfileWallHelper.ResolveProfileAxisDirectionXy(ptsMm, axisStartMm, axisEndMm);
            double? actualSketchLengthMm = TryReadActualProfileSketchLengthMm(b.Doc, wall, axisDir);
            bool isCurtainWall = wall.WallType?.Kind == WallKind.Curtain;

            var cmp = ProfileWallHelper.CompareProfileWallBbox(
                expectedBbox,
                actualBbox,
                toleranceMm,
                actualSketchLengthMm,
                checkZAndSketchLengthOnly: isCurtainWall);

            var warning = ProfileWallHelper.BuildProfileWallVerifyWarning(syncKey, wall.Id.Value, cmp);
            if (warning != null)
                b.Warnings.Add(warning);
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
                            RoomBoundingHelper.TryApplyToElement(updatedFloor, el);
                            return new BimApplyItemResult { Element = updatedFloor, Action = "updated_in_place" };
                        }
                    }
                }

                if (b.Doc.GetElement(floorId) != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, floorId, syncKey);
                    b.Doc.Delete(floorId);
                }
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            var created = Floor.Create(b.Doc, loops, floorTypeId, levelId);
            created.get_Parameter(BuiltInParameter.FLOOR_HEIGHTABOVELEVEL_PARAM)?.Set(offsetFt);
            created.get_Parameter(BuiltInParameter.FLOOR_PARAM_IS_STRUCTURAL)?.Set(structural ? 1 : 0);
            RoomBoundingHelper.TryApplyToElement(created, el);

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
                            RoomBoundingHelper.TryApplyToElement(updatedCeiling, el);
                            return new BimApplyItemResult { Element = updatedCeiling, Action = "updated_in_place" };
                        }
                    }
                }

                if (b.Doc.GetElement(ceilingId) != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, ceilingId, syncKey);
                    b.Doc.Delete(ceilingId);
                }
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            var created = Ceiling.Create(b.Doc, loops, ceilingTypeId, levelId);
            created.get_Parameter(BuiltInParameter.CEILING_HEIGHTABOVELEVEL_PARAM)?.Set(offsetFt);
            RoomBoundingHelper.TryApplyToElement(created, el);

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        internal static RoofEdgeSegment2d ToRoofEdgeSegment2d(Curve c)
        {
            if (c == null)
                return new RoofEdgeSegment2d(0.0, 0.0, 0.0, 0.0, 0.0);
            try
            {
                var mid = c.Evaluate(0.5, true);
                var deriv = c.ComputeDerivatives(0.5, true);
                var tan = deriv?.BasisX;
                if (tan == null || (Math.Abs(tan.X) < 1e-9 && Math.Abs(tan.Y) < 1e-9))
                {
                    var p0 = c.GetEndPoint(0);
                    var p1 = c.GetEndPoint(1);
                    return RoofEdgeSegment2d.FromEndpoints(p0.X, p0.Y, p1.X, p1.Y);
                }
                return new RoofEdgeSegment2d(mid.X, mid.Y, tan.X, tan.Y, c.Length);
            }
            catch
            {
                try
                {
                    var p0 = c.GetEndPoint(0);
                    var p1 = c.GetEndPoint(1);
                    return RoofEdgeSegment2d.FromEndpoints(p0.X, p0.Y, p1.X, p1.Y);
                }
                catch
                {
                    return new RoofEdgeSegment2d(0.0, 0.0, 0.0, 0.0, 0.0);
                }
            }
        }

        private static void ApplyRoofEdgeSlopes(
            FootPrintRoof roof,
            IReadOnlyList<ModelCurve> createdCurves,
            IReadOnlyList<RoofEdgeSegment2d> boundarySegments,
            IReadOnlyList<RoofEdgeSlope> edgeSlopes,
            string syncKey,
            List<Dictionary<string, object>> warnings)
        {
            if (roof == null || createdCurves == null || createdCurves.Count == 0 || edgeSlopes == null || edgeSlopes.Count == 0)
                return;

            var createdSegments = new List<RoofEdgeSegment2d>(createdCurves.Count);
            foreach (var mc in createdCurves)
                createdSegments.Add(ToRoofEdgeSegment2d(mc?.GeometryCurve));

            int[] matched = RoofSlopeHelper.MatchCurvesToBoundaryEdges(createdSegments, boundarySegments);
            for (int i = 0; i < createdCurves.Count; i++)
            {
                var mc = createdCurves[i];
                if (mc == null) continue;
                int bIdx = (matched[i] >= 0 && matched[i] < edgeSlopes.Count)
                    ? matched[i]
                    : (i % edgeSlopes.Count);
                var es = edgeSlopes[bIdx];
                try
                {
                    roof.set_DefinesSlope(mc, es.DefinesSlope);
                    if (es.DefinesSlope)
                        roof.set_SlopeAngle(mc, es.SlopeTan);
                }
                catch (Exception ex)
                {
                    warnings?.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "roof_slope",
                        ["severity"] = "warning",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Failed setting roof edge #{bIdx} slope (defines_slope={es.DefinesSlope}, deg={es.SlopeDeg}): {ex.Message}"
                    });
                }
            }
        }

        private static BimApplyItemResult UpsertRoof(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var roofType = ResolveRoofType(b, JsonCodec.GetString(el, "type_name"), syncKey);
            double offsetFt = b.Ctx.ToFeet(GetDouble(el, "offset", 0.0));

            var loops = BuildLoopsWithOpenings(b, el);
            var boundarySegments = new List<RoofEdgeSegment2d>();
            foreach (var c in loops[0])
                boundarySegments.Add(ToRoofEdgeSegment2d(c));
            var edgeSlopes = RoofSlopeHelper.ResolveEdgeSlopes(el, boundarySegments.Count);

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
                            ApplyRoofEdgeSlopes(roofInScope, createdCurves, boundarySegments, edgeSlopes, syncKey, b.Warnings);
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
                            RoomBoundingHelper.TryApplyToElement(updatedRoof, el);

                            CutRoofOpenings(b, updatedRoof, loops, syncKey);
                            return new BimApplyItemResult { Element = updatedRoof, Action = "updated_in_place" };
                        }
                    }
                }

                if (b.Doc.GetElement(roofId) != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, roofId, syncKey);
                    b.Doc.Delete(roofId);
                }
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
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
            RoomBoundingHelper.TryApplyToElement(created, el);

            if (mapping != null)
            {
                var createdCurves = new List<ModelCurve>();
                foreach (ModelCurve mc in mapping)
                {
                    if (mc != null)
                        createdCurves.Add(mc);
                }
                ApplyRoofEdgeSlopes(created, createdCurves, boundarySegments, edgeSlopes, syncKey, b.Warnings);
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

        internal const double ToposolidVertexSnapTolFt = 1.0 / 304.8; // 1.0 mm matching bimmux-geom SNAP_TOL_MM

        /// <summary>
        /// Pure-managed extractor for toposolid opening curve lists.
        /// Accepts either bare curve loops (<c>[curve, ...]</c>) or wrapper objects (<c>{"boundary": [curve, ...]}</c>).
        /// </summary>
        internal static List<IList<object>> ExtractToposolidOpeningLoopsRaw(Dictionary<string, object> el)
        {
            var result = new List<IList<object>>();
            if (el == null || !el.TryGetValue("openings", out var opObj) || !(opObj is IList<object> openings))
                return result;

            foreach (var op in openings)
            {
                if (op is IList<object> opLoop && opLoop.Count > 0)
                {
                    result.Add(opLoop);
                }
                else if (op is Dictionary<string, object> opDict &&
                    opDict.TryGetValue("boundary", out var bObj) &&
                    bObj is IList<object> bLoop &&
                    bLoop.Count > 0)
                {
                    result.Add(bLoop);
                }
            }
            return result;
        }

        /// <summary>
        /// Pure-managed extractor for toposolid split lines (pairs of XY points in document units).
        /// Reads <c>split_lines</c> first, falling back to <c>extensions.bimcraft_split_lines</c>.
        /// </summary>
        internal static List<((double X, double Y) Start, (double X, double Y) End)> ExtractToposolidSplitLinesRaw(
            Dictionary<string, object> el)
        {
            var result = new List<((double X, double Y) Start, (double X, double Y) End)>();
            if (el == null)
                return result;

            IList<object> rawLines = null;
            if (el.TryGetValue("split_lines", out var slObj) && slObj is IList<object> slList)
                rawLines = slList;
            else if (el.TryGetValue("extensions", out var extObj) && extObj is Dictionary<string, object> extMap &&
                extMap.TryGetValue("bimcraft_split_lines", out var extSlObj) && extSlObj is IList<object> extSlList)
                rawLines = extSlList;

            if (rawLines == null)
                return result;

            bool TryReadXy(object obj, out (double X, double Y) pt)
            {
                pt = (0.0, 0.0);
                if (!(obj is IList<object> arr) || arr.Count < 2)
                    return false;
                try
                {
                    double x = Convert.ToDouble(arr[0], System.Globalization.CultureInfo.InvariantCulture);
                    double y = Convert.ToDouble(arr[1], System.Globalization.CultureInfo.InvariantCulture);
                    if (double.IsNaN(x) || double.IsInfinity(x) || double.IsNaN(y) || double.IsInfinity(y))
                        return false;
                    pt = (x, y);
                    return true;
                }
                catch
                {
                    return false;
                }
            }

            foreach (var item in rawLines)
            {
                if (!(item is IList<object> pair) || pair.Count != 2)
                    continue;
                if (!TryReadXy(pair[0], out var a) || !TryReadXy(pair[1], out var b))
                    continue;
                double dx = b.X - a.X;
                double dy = b.Y - a.Y;
                if (Math.Sqrt(dx * dx + dy * dy) <= 1e-6)
                    continue;
                result.Add((a, b));
            }
            return result;
        }

        /// <summary>
        /// Pure-managed XY deduplicator for toposolid elevation points (keeps the first point within <paramref name="xyTol"/>).
        /// </summary>
        internal static List<(double X, double Y, double Z)> DeduplicatePointsXy(
            IReadOnlyList<(double X, double Y, double Z)> points,
            double xyTol = ToposolidVertexSnapTolFt)
        {
            var result = new List<(double X, double Y, double Z)>();
            if (points == null)
                return result;

            double tolSq = xyTol * xyTol;
            foreach (var p in points)
            {
                if (double.IsNaN(p.X) || double.IsInfinity(p.X) ||
                    double.IsNaN(p.Y) || double.IsInfinity(p.Y) ||
                    double.IsNaN(p.Z) || double.IsInfinity(p.Z))
                    continue;

                bool dup = false;
                for (int i = 0; i < result.Count; i++)
                {
                    double dx = p.X - result[i].X;
                    double dy = p.Y - result[i].Y;
                    if (dx * dx + dy * dy <= tolSq)
                    {
                        dup = true;
                        break;
                    }
                }
                if (!dup)
                    result.Add(p);
            }
            return result;
        }

        /// <summary>
        /// Pure-managed nearest-XY index lookup within <paramref name="xyTol"/>. Returns -1 when no point matches.
        /// </summary>
        internal static int FindNearestPointXyIndex(
            IReadOnlyList<(double X, double Y, double Z)> points,
            double x,
            double y,
            double xyTol = ToposolidVertexSnapTolFt)
        {
            if (points == null || points.Count == 0)
                return -1;

            int bestIdx = -1;
            double bestDistSq = xyTol * xyTol;
            for (int i = 0; i < points.Count; i++)
            {
                double dx = points[i].X - x;
                double dy = points[i].Y - y;
                double dSq = dx * dx + dy * dy;
                if (dSq <= bestDistSq)
                {
                    bestDistSq = dSq;
                    bestIdx = i;
                }
            }
            return bestIdx;
        }

        /// <summary>
        /// Pure-managed vertex offset delta from the vertex's current absolute Z to its absolute IR target Z.
        /// Keeps <c>points</c> absolute so a non-zero <c>offset</c> is never added twice.
        /// </summary>
        internal static double ComputeToposolidVertexOffsetDeltaFt(double targetAbsZFt, double currentAbsZFt) =>
            targetAbsZFt - currentAbsZFt;

        /// <summary>
        /// Pure-managed check for whether a pulled toposolid's slab shape was edited and should emit <c>points</c>.
        /// </summary>
        internal static bool ShouldEmitPulledToposolidPoints(
            IReadOnlyList<(double X, double Y, double Z)> verticesFt,
            double flatZFt,
            bool hasNonCornerVertex,
            bool hasUserSplitLines,
            double zTolFt = 1e-4)
        {
            if (verticesFt == null || verticesFt.Count == 0)
                return false;
            if (hasNonCornerVertex || hasUserSplitLines)
                return true;
            for (int i = 0; i < verticesFt.Count; i++)
            {
                if (Math.Abs(verticesFt[i].Z - flatZFt) > zTolFt)
                    return true;
            }
            return false;
        }

        /// <summary>
        /// Pure-managed deduplication and deterministic ordering of pulled user-drawn split lines.
        /// </summary>
        internal static List<((double X, double Y) Start, (double X, double Y) End)> CanonicalizePulledSplitLines(
            IReadOnlyList<((double X, double Y) Start, (double X, double Y) End)> lines,
            double tol = 1e-4)
        {
            var result = new List<((double X, double Y) Start, (double X, double Y) End)>();
            if (lines == null)
                return result;

            double tolSq = tol * tol;
            foreach (var raw in lines)
            {
                var a = raw.Start;
                var b = raw.End;
                double lenSq = (b.X - a.X) * (b.X - a.X) + (b.Y - a.Y) * (b.Y - a.Y);
                if (lenSq <= tolSq)
                    continue;

                if (b.X < a.X - tol || (Math.Abs(b.X - a.X) <= tol && b.Y < a.Y - tol))
                {
                    var tmp = a;
                    a = b;
                    b = tmp;
                }

                bool dup = false;
                for (int i = 0; i < result.Count; i++)
                {
                    var ex = result[i];
                    double d0 = (ex.Start.X - a.X) * (ex.Start.X - a.X) + (ex.Start.Y - a.Y) * (ex.Start.Y - a.Y);
                    double d1 = (ex.End.X - b.X) * (ex.End.X - b.X) + (ex.End.Y - b.Y) * (ex.End.Y - b.Y);
                    if (d0 <= tolSq && d1 <= tolSq)
                    {
                        dup = true;
                        break;
                    }
                }
                if (!dup)
                    result.Add((a, b));
            }

            result.Sort((p, q) =>
            {
                int cmp = p.Start.X.CompareTo(q.Start.X);
                if (cmp != 0) return cmp;
                cmp = p.Start.Y.CompareTo(q.Start.Y);
                if (cmp != 0) return cmp;
                cmp = p.End.X.CompareTo(q.End.X);
                if (cmp != 0) return cmp;
                return p.End.Y.CompareTo(q.End.Y);
            });
            return result;
        }

        private static void AddToposolidWarning(BimBuildContext b, string syncKey, string message)
        {
            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "toposolid",
                ["severity"] = "warning",
                ["sync_key"] = syncKey,
                ["message"] = message
            });
        }

        private static SlabShapeVertex AddSlabShapePointCompat(SlabShapeEditor sse, XYZ pt)
        {
#if REVIT2024
            return sse.DrawPoint(pt);
#else
            return sse.AddPoint(pt);
#endif
        }

        private static bool TryAddSlabShapeSplitLineCompat(
            SlabShapeEditor sse,
            SlabShapeVertex startVertex,
            SlabShapeVertex endVertex)
        {
#if REVIT2024
            var creases = sse.DrawSplitLine(startVertex, endVertex);
            return creases != null && !creases.IsEmpty;
#else
            var creases = sse.AddSplitLine(startVertex, endVertex);
            return creases != null && creases.Count > 0;
#endif
        }

        private static double TrySampleToposolidTopFaceZ(Toposolid topo, double x, double y, double fallbackZFt)
        {
            try
            {
                var geom = topo.get_Geometry(new Options { DetailLevel = ViewDetailLevel.Fine });
                if (geom == null)
                    return fallbackZFt;

                var ray = Line.CreateBound(
                    new XYZ(x, y, fallbackZFt - 1000.0),
                    new XYZ(x, y, fallbackZFt + 1000.0));
                double bestZ = double.NegativeInfinity;

                foreach (GeometryObject obj in geom)
                {
                    if (!(obj is Solid solid) || solid.Faces.Size == 0)
                        continue;
                    foreach (Face face in solid.Faces)
                    {
                        if (face.Intersect(ray, out IntersectionResultArray results) == SetComparisonResult.Overlap && results != null)
                        {
                            for (int i = 0; i < results.Size; i++)
                            {
                                var pt = results.get_Item(i)?.XYZPoint;
                                if (pt != null && pt.Z > bestZ)
                                    bestZ = pt.Z;
                            }
                        }
                    }
                }

                return double.IsNegativeInfinity(bestZ) ? fallbackZFt : bestZ;
            }
            catch
            {
                return fallbackZFt;
            }
        }

        private static void ApplyToposolidOffsetAndShape(
            BimBuildContext b,
            Toposolid topo,
            Level level,
            double offsetFt,
            IReadOnlyList<XYZ> pointsFt,
            IReadOnlyList<(XYZ Start, XYZ End)> splitLinesFt,
            string syncKey)
        {
            var sse = topo.GetSlabShapeEditor();
            if (sse != null && sse.IsEnabled)
            {
                sse.ResetSlabShape();
                b.Doc.Regenerate();
            }

            var offParam = topo.get_Parameter(BuiltInParameter.TOPOSOLID_HEIGHTABOVELEVEL_PARAM);
            if (offParam != null && !offParam.IsReadOnly)
                offParam.Set(offsetFt);
            b.Doc.Regenerate();

            bool hasPoints = pointsFt != null && pointsFt.Count > 0;
            bool hasSplitLines = splitLinesFt != null && splitLinesFt.Count > 0;
            if (!hasPoints && !hasSplitLines)
                return;

            if (sse == null)
            {
                AddToposolidWarning(b, syncKey,
                    "Toposolid SlabShapeEditor is unavailable; elevation points and split lines were not applied.");
                return;
            }

            sse.Enable();
            b.Doc.Regenerate();

            List<SlabShapeVertex> ReadVertices()
            {
                var list = new List<SlabShapeVertex>();
                foreach (SlabShapeVertex v in sse.SlabShapeVertices)
                {
                    if (v != null && v.IsValidObject && v.VertexType != SlabShapeVertexType.Invalid)
                        list.Add(v);
                }
                return list;
            }

            var initialVerts = ReadVertices();
            double baseZFt = initialVerts.Count > 0
                ? initialVerts[0].Position.Z
                : (level.ProjectElevation + offsetFt);

            if (hasPoints)
            {
                var existingCoords = initialVerts.Select(v => (v.Position.X, v.Position.Y, v.Position.Z)).ToList();
                var flatToAdd = new List<XYZ>();
                foreach (var pt in pointsFt)
                {
                    if (FindNearestPointXyIndex(existingCoords, pt.X, pt.Y, ToposolidVertexSnapTolFt) < 0)
                        flatToAdd.Add(new XYZ(pt.X, pt.Y, baseZFt));
                }

                if (flatToAdd.Count > 0)
                {
                    bool batchOk = false;
                    try
                    {
                        sse.AddPoints(flatToAdd);
                        batchOk = true;
                    }
                    catch
                    {
                        batchOk = false;
                    }

                    if (!batchOk)
                    {
                        foreach (var fp in flatToAdd)
                        {
                            try
                            {
                                var added = AddSlabShapePointCompat(sse, fp);
                                if (added == null)
                                {
                                    AddToposolidWarning(b, syncKey,
                                        $"Toposolid point ({fp.X * 304.8:F1}, {fp.Y * 304.8:F1}) mm could not be added to the top surface.");
                                }
                            }
                            catch (Exception ex)
                            {
                                AddToposolidWarning(b, syncKey,
                                    $"Toposolid point ({fp.X * 304.8:F1}, {fp.Y * 304.8:F1}) mm failed: {ex.Message}");
                            }
                        }
                    }
                    b.Doc.Regenerate();
                }

                var targetCoords = pointsFt.Select(p => (p.X, p.Y, p.Z)).ToList();
                var allVerts = ReadVertices();
                foreach (var v in allVerts)
                {
                    int idx = FindNearestPointXyIndex(targetCoords, v.Position.X, v.Position.Y, ToposolidVertexSnapTolFt);
                    if (idx < 0)
                        continue;
                    double deltaFt = ComputeToposolidVertexOffsetDeltaFt(pointsFt[idx].Z, v.Position.Z);
                    if (Math.Abs(deltaFt) > 1e-5)
                    {
                        try
                        {
                            sse.ModifySubElement(v, deltaFt);
                        }
                        catch (Exception ex)
                        {
                            AddToposolidWarning(b, syncKey,
                                $"Toposolid vertex elevation update at ({v.Position.X * 304.8:F1}, {v.Position.Y * 304.8:F1}) mm failed: {ex.Message}");
                        }
                    }
                }
                b.Doc.Regenerate();
            }

            if (hasSplitLines)
            {
                bool EnsureSplitEndpointVertex(XYZ targetXy)
                {
                    var verts = ReadVertices();
                    var coords = verts.Select(v => (v.Position.X, v.Position.Y, v.Position.Z)).ToList();
                    if (FindNearestPointXyIndex(coords, targetXy.X, targetXy.Y, ToposolidVertexSnapTolFt) >= 0)
                        return true;

                    double sampleZ = TrySampleToposolidTopFaceZ(topo, targetXy.X, targetXy.Y, baseZFt);
                    var added = AddSlabShapePointCompat(sse, new XYZ(targetXy.X, targetXy.Y, sampleZ));
                    if (added == null)
                        return false;
                    b.Doc.Regenerate();
                    return true;
                }

                for (int i = 0; i < splitLinesFt.Count; i++)
                {
                    var (sPt, ePt) = splitLinesFt[i];
                    try
                    {
                        if (!EnsureSplitEndpointVertex(sPt) || !EnsureSplitEndpointVertex(ePt))
                        {
                            AddToposolidWarning(b, syncKey,
                                $"Toposolid split line #{i + 1} endpoints could not be placed on the top surface; keeping terrain.");
                            continue;
                        }

                        var verts = ReadVertices();
                        var coords = verts.Select(v => (v.Position.X, v.Position.Y, v.Position.Z)).ToList();
                        int sIdx = FindNearestPointXyIndex(coords, sPt.X, sPt.Y, ToposolidVertexSnapTolFt);
                        int eIdx = FindNearestPointXyIndex(coords, ePt.X, ePt.Y, ToposolidVertexSnapTolFt);
                        if (sIdx < 0 || eIdx < 0 || sIdx == eIdx)
                        {
                            AddToposolidWarning(b, syncKey,
                                $"Toposolid split line #{i + 1} did not resolve two distinct vertices; keeping terrain.");
                            continue;
                        }

                        if (!TryAddSlabShapeSplitLineCompat(sse, verts[sIdx], verts[eIdx]))
                        {
                            AddToposolidWarning(b, syncKey,
                                $"Toposolid split line #{i + 1} created no creases; keeping terrain.");
                        }
                        else
                        {
                            b.Doc.Regenerate();
                        }
                    }
                    catch (Exception ex)
                    {
                        AddToposolidWarning(b, syncKey,
                            $"Toposolid split line #{i + 1} failed ({ex.Message}); keeping terrain.");
                    }
                }
            }
        }

        private static BimApplyItemResult UpsertToposolid(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            double? thicknessMm = ResolveToposolidThicknessMm(el, b.Ctx.ToFeet(1.0) * 304.8);
            string materialName = JsonCodec.GetString(el, "material");
            var topoType = ResolveToposolidType(b, JsonCodec.GetString(el, "type_name"), thicknessMm, materialName, syncKey);
            double offsetFt = b.Ctx.ToFeet(GetDouble(el, "offset", 0.0));

            var outerLoop = GeometryConverter.ToRevitCurveLoop(GeometryConverter.GetList(el, "boundary"), b.Ctx, b.ShortCurveTol);
            var loops = new List<CurveLoop> { outerLoop };
            foreach (var opLoopRaw in ExtractToposolidOpeningLoopsRaw(el))
                loops.Add(GeometryConverter.ToRevitCurveLoop(opLoopRaw, b.Ctx, b.ShortCurveTol));

            var rawPointsFt = new List<(double X, double Y, double Z)>();
            if (el.TryGetValue("points", out var ptsObj) && ptsObj is IList<object> rawPts)
            {
                foreach (var p in rawPts)
                {
                    if (p is IList<object> pArr && pArr.Count == 3)
                    {
                        var xyz = b.Ctx.ToRevitXyz(pArr);
                        rawPointsFt.Add((xyz.X, xyz.Y, xyz.Z));
                    }
                }
            }
            var points = DeduplicatePointsXy(rawPointsFt, ToposolidVertexSnapTolFt)
                .Select(p => new XYZ(p.X, p.Y, p.Z))
                .ToList();

            var splitLines = ExtractToposolidSplitLinesRaw(el)
                .Select(pair => (
                    b.Ctx.ToRevitXyz(pair.Start.X, pair.Start.Y, 0.0),
                    b.Ctx.ToRevitXyz(pair.End.X, pair.End.Y, 0.0)))
                .ToList();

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

                                ApplyToposolidOffsetAndShape(b, updatedTopo, level, offsetFt, points, splitLines, syncKey);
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
                {
                    WarnIfHostedAnnotationsWillBeLost(b, topoId, syncKey);
                    b.Doc.Delete(topoId);
                }
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            Toposolid created = Toposolid.Create(b.Doc, loops, topoTypeId, levelId);
            ApplyToposolidOffsetAndShape(b, created, level, offsetFt, points, splitLines, syncKey);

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
                        AddToposolidWarning(b, syncKey, $"Toposolid Sub-Division failed: {ex.Message}");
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
                WarnIfHostedAnnotationsWillBeLost(b, existingOpening, JsonCodec.GetString(el, "sync_key", string.Empty));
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

        /// <summary>
        /// Pure-managed selector for the best plan view on <paramref name="targetLevelId"/> to host
        /// room separation lines: prefers FloorPlan, then EngineeringPlan, then CeilingPlan (never AreaPlan).
        /// </summary>
        internal static int SelectRoomSeparatorPlanViewIndex(
            IReadOnlyList<(string ViewTypeName, long LevelId)> candidates,
            long targetLevelId)
        {
            if (candidates == null || candidates.Count == 0)
                return -1;

            int bestIdx = -1;
            int bestRank = int.MaxValue;
            for (int i = 0; i < candidates.Count; i++)
            {
                if (candidates[i].LevelId != targetLevelId)
                    continue;
                string vt = (candidates[i].ViewTypeName ?? string.Empty).Trim();
                int rank = vt.Equals("FloorPlan", StringComparison.OrdinalIgnoreCase) ? 0
                    : vt.Equals("EngineeringPlan", StringComparison.OrdinalIgnoreCase) ? 1
                    : vt.Equals("CeilingPlan", StringComparison.OrdinalIgnoreCase) ? 2
                    : int.MaxValue;
                if (rank < bestRank)
                {
                    bestRank = rank;
                    bestIdx = i;
                }
            }
            return bestIdx;
        }

        /// <summary>
        /// Pure-managed check for whether an existing room separation line can be updated in place
        /// by replacing its <c>LocationCurve.Curve</c> (same elevation plane and compatible curve type).
        /// </summary>
        internal static bool CanUpdateRoomSeparatorCurveInPlace(
            bool existingIsRoomSeparator,
            double existingElevationFt,
            double targetElevationFt,
            string existingCurveType,
            string targetCurveType,
            double tolFt = 1e-4)
        {
            if (!existingIsRoomSeparator)
                return false;
            if (double.IsNaN(existingElevationFt) || double.IsInfinity(existingElevationFt))
                return false;
            if (Math.Abs(existingElevationFt - targetElevationFt) > tolFt)
                return false;
            if (string.IsNullOrWhiteSpace(existingCurveType) || string.IsNullOrWhiteSpace(targetCurveType))
                return false;
            return string.Equals(existingCurveType.Trim(), targetCurveType.Trim(), StringComparison.OrdinalIgnoreCase);
        }

        /// <summary>
        /// Pure-managed validator and extractor for an IR <c>room_separator</c> element's planar curve.
        /// Accepts <c>line</c> (start, end) or <c>arc</c> (start, mid, end).
        /// </summary>
        internal static bool TryPlanRoomSeparatorCurve(
            Dictionary<string, object> el,
            out string curveType,
            out double[] start,
            out double[] mid,
            out double[] end,
            out string errorReason)
        {
            curveType = string.Empty;
            start = null;
            mid = null;
            end = null;
            errorReason = string.Empty;

            var curveObj = JsonCodec.GetObject(el, "curve");
            if (curveObj == null)
            {
                errorReason = "room_separator requires a 'curve' object.";
                return false;
            }

            string rawType = (JsonCodec.GetString(curveObj, "type", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            if (rawType != "line" && rawType != "arc")
            {
                errorReason = $"room_separator curve type '{rawType}' is unsupported; expected 'line' or 'arc'.";
                return false;
            }

            bool TryReadPt(string key, out double[] pt)
            {
                pt = null;
                if (!curveObj.TryGetValue(key, out var raw) || !(raw is IList<object> list) || list.Count != 3)
                    return false;
                try
                {
                    double x = Convert.ToDouble(list[0]);
                    double y = Convert.ToDouble(list[1]);
                    double z = Convert.ToDouble(list[2]);
                    if (double.IsNaN(x) || double.IsInfinity(x) || double.IsNaN(y) || double.IsInfinity(y) || double.IsNaN(z) || double.IsInfinity(z))
                        return false;
                    pt = new[] { x, y, z };
                    return true;
                }
                catch
                {
                    return false;
                }
            }

            if (!TryReadPt("start", out start) || !TryReadPt("end", out end))
            {
                errorReason = "room_separator curve requires finite 'start' and 'end' coordinates.";
                return false;
            }

            if (rawType == "arc")
            {
                if (!TryReadPt("mid", out mid))
                {
                    errorReason = "room_separator arc curve requires a finite 'mid' coordinate.";
                    return false;
                }
            }

            double dx = end[0] - start[0];
            double dy = end[1] - start[1];
            double chordLen = Math.Sqrt(dx * dx + dy * dy);
            if (chordLen < 1e-6)
            {
                errorReason = "room_separator curve has zero horizontal length.";
                return false;
            }

            curveType = rawType;
            return true;
        }

        /// <summary>
        /// Pure-managed resolver matching a Revit model curve elevation to the nearest level name
        /// when <c>CurveElement.LevelId</c> is <c>InvalidElementId</c>.
        /// </summary>
        internal static string ResolveNearestLevelNameByElevationFt(
            IReadOnlyList<(string Name, double ElevationFt)> levels,
            double zFt)
        {
            if (levels == null || levels.Count == 0 || double.IsNaN(zFt) || double.IsInfinity(zFt))
                return string.Empty;

            string bestName = string.Empty;
            double bestDist = double.MaxValue;
            for (int i = 0; i < levels.Count; i++)
            {
                double d = Math.Abs(levels[i].ElevationFt - zFt);
                if (d < bestDist)
                {
                    bestDist = d;
                    bestName = levels[i].Name ?? string.Empty;
                }
            }
            return bestName;
        }

        private static ViewPlan ResolveOrCreatePlanViewForLevel(BimBuildContext b, Level level, string syncKey)
        {
            var planViews = new FilteredElementCollector(b.Doc)
                .OfClass(typeof(ViewPlan))
                .Cast<ViewPlan>()
                .Where(v => !v.IsTemplate && v.GenLevel != null)
                .ToList();

            var candidateMeta = planViews
                .Select(v => (v.ViewType.ToString(), v.GenLevel.Id.Value))
                .ToList();
            int idx = SelectRoomSeparatorPlanViewIndex(candidateMeta, level.Id.Value);
            if (idx >= 0)
                return planViews[idx];

            var floorPlanVft = new FilteredElementCollector(b.Doc)
                .OfClass(typeof(ViewFamilyType))
                .Cast<ViewFamilyType>()
                .FirstOrDefault(vft => vft.ViewFamily == ViewFamily.FloorPlan);

            if (floorPlanVft == null)
            {
                throw new BimmuxException(
                    "MISSING_FLOOR_PLAN",
                    $"No plan view or FloorPlan ViewFamilyType exists on level '{level.Name}' to create room_separator '{syncKey}'.",
                    hint: $"Create a Floor Plan view for level '{level.Name}' in Revit before applying kind='room_separator'.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "level");
            }

            var createdPlan = ViewPlan.Create(b.Doc, floorPlanVft.Id, level.Id);
            if (createdPlan == null)
            {
                throw new InvalidOperationException(
                    $"Revit returned null creating FloorPlan view on level '{level.Name}' for room_separator '{syncKey}'.");
            }
            return createdPlan;
        }

        private static SketchPlane ResolveSketchPlaneAtElevation(Document doc, ViewPlan planView, double zFt)
        {
            if (planView?.SketchPlane != null)
            {
                try
                {
                    var p = planView.SketchPlane.GetPlane();
                    if (Math.Abs(p.Origin.Z - zFt) <= 1e-4 && Math.Abs(Math.Abs(p.Normal.Z) - 1.0) <= 1e-4)
                        return planView.SketchPlane;
                }
                catch { }
            }
            var levelPlane = Plane.CreateByNormalAndOrigin(XYZ.BasisZ, new XYZ(0.0, 0.0, zFt));
            return SketchPlane.Create(doc, levelPlane);
        }

        private static BimApplyItemResult UpsertRoomSeparator(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            if (!TryPlanRoomSeparatorCurve(el, out var targetCurveType, out _, out _, out _, out var errReason))
            {
                throw new BimmuxException(
                    "INVALID_GEOMETRY",
                    $"Invalid room_separator '{syncKey}': {errReason}",
                    hint: "Provide a 'curve' of type 'line' (start, end) or 'arc' (start, mid, end) with non-zero length.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "curve");
            }

            var curveObj = JsonCodec.GetObject(el, "curve");
            var rawCurve = GeometryConverter.ToRevitCurve(curveObj, b.Ctx, b.ShortCurveTol);
            double zFt = level.ProjectElevation;
            var levelPlane = Plane.CreateByNormalAndOrigin(XYZ.BasisZ, new XYZ(0.0, 0.0, zFt));
            var planarCurve = ProjectCurveOntoPlane(rawCurve, levelPlane, b.ShortCurveTol);

            bool recreated = false;
            if (existing?.Element is ModelCurve existingMc
                && existingMc.Category != null
                && existingMc.Category.Id.Value == (long)BuiltInCategory.OST_RoomSeparationLines)
            {
                double existingZFt = double.NaN;
                if (existingMc.SketchPlane != null)
                {
                    try { existingZFt = existingMc.SketchPlane.GetPlane().Origin.Z; } catch { }
                }
                if (double.IsNaN(existingZFt) && existingMc.GeometryCurve != null)
                {
                    existingZFt = existingMc.GeometryCurve.GetEndPoint(0).Z;
                }
                string existingCurveType = existingMc.GeometryCurve is Arc ? "arc" : "line";

                if (CanUpdateRoomSeparatorCurveInPlace(true, existingZFt, zFt, existingCurveType, targetCurveType)
                    && existingMc.Location is LocationCurve lc)
                {
                    try
                    {
                        lc.Curve = planarCurve;
                        return new BimApplyItemResult { Element = existingMc, Action = "updated_in_place" };
                    }
                    catch
                    {
                        // Fall through to clean delete + recreate if Revit refuses curve replacement.
                    }
                }

                WarnIfHostedAnnotationsWillBeLost(b, existingMc, syncKey);
                b.Doc.Delete(existingMc.Id);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                b.Doc.Delete(existing.Element.Id);
                recreated = true;
            }

            var planView = ResolveOrCreatePlanViewForLevel(b, level, syncKey);
            var sketchPlane = ResolveSketchPlaneAtElevation(b.Doc, planView, zFt);
            var curveArray = new CurveArray();
            curveArray.Append(planarCurve);

            var createdLines = b.Doc.Create.NewRoomBoundaryLines(sketchPlane, curveArray, planView);
            ModelCurve created = null;
            if (createdLines != null)
            {
                foreach (ModelCurve mc in createdLines)
                {
                    if (mc != null)
                    {
                        created = mc;
                        break;
                    }
                }
            }
            if (created == null)
            {
                throw new InvalidOperationException(
                    $"Revit returned no room separation line creating '{syncKey}' on level '{level.Name}'.");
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

                WarnIfHostedAnnotationsWillBeLost(b, existingRoom, syncKey);
                b.Doc.Delete(existingRoom.Id);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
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
                WarnIfHostedAnnotationsWillBeLost(b, existingArea, syncKey);
                b.Doc.Delete(existingArea.Id);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                DeleteOwnedAreaBoundaryLines(b.Doc, syncKey);
                WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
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

        // ------------------------------------------------------------------
        // Stairs, Ramps, and Railings (native Revit API builders + pure-managed helpers)
        // ------------------------------------------------------------------

        internal sealed class StairRunGeometryResult
        {
            public (double X, double Y, double Z) StartFt { get; set; }
            public (double X, double Y, double Z) EndFt { get; set; }
            public double RunLengthFt { get; set; }
            public double WidthFt { get; set; }
            public double DirX { get; set; }
            public double DirY { get; set; }
        }

        internal sealed class RampGeometrySpec
        {
            public List<((double X, double Y) Start, (double X, double Y) End)> BoundaryEdgesFt { get; set; } =
                new List<((double X, double Y) Start, (double X, double Y) End)>();
            public (double X, double Y) SlopeArrowTailFt { get; set; }
            public (double X, double Y) SlopeArrowHeadFt { get; set; }
            public double RunLengthFt { get; set; }
            public double RiseFt { get; set; }
            /// <summary>
            /// Tangent slope ratio (rise / run) required by Revit <c>Floor.Create(..., slopeArrow, slope)</c>.
            /// </summary>
            public double SlopeTan { get; set; }
            public double SlopeAngleRad { get; set; }
            public double BaseOffsetFt { get; set; }
        }

        /// <summary>
        /// Pure-managed desired riser count calculation for stairs.
        /// Uses explicit <paramref name="explicitRiserCount"/> when >= 2; otherwise divides
        /// <paramref name="totalHeightFt"/> by <paramref name="maxRiserHeightFt"/> (default 180 mm).
        /// </summary>
        internal static int ComputeDesiredRisers(
            double totalHeightFt,
            int? explicitRiserCount,
            double? maxRiserHeightFt = null)
        {
            if (explicitRiserCount.HasValue && explicitRiserCount.Value >= 1)
                return Math.Max(2, explicitRiserCount.Value);

            double maxRiser = (maxRiserHeightFt.HasValue && maxRiserHeightFt.Value > 1e-4)
                ? maxRiserHeightFt.Value
                : (180.0 / 304.8);
            int count = (int)Math.Ceiling(Math.Max(totalHeightFt, 0.01) / maxRiser);
            return Math.Max(2, count);
        }

        /// <summary>
        /// Pure-managed top-offset and effective total height calculation for stairs constrained
        /// between <paramref name="baseLevelElevFt"/> and <paramref name="topLevelElevFt"/>.
        /// </summary>
        internal static (double TopOffsetFt, double EffectiveHeightFt) ComputeStairTopOffsetFt(
            double baseLevelElevFt,
            double baseOffsetFt,
            double topLevelElevFt,
            double? explicitTopOffsetFt,
            double? explicitHeightFt)
        {
            double baseElevFt = baseLevelElevFt + baseOffsetFt;
            if (explicitHeightFt.HasValue && explicitHeightFt.Value > 1e-4)
            {
                double topOff = (baseElevFt + explicitHeightFt.Value) - topLevelElevFt;
                return (topOff, explicitHeightFt.Value);
            }

            double topOffset = explicitTopOffsetFt ?? 0.0;
            double effHeight = (topLevelElevFt + topOffset) - baseElevFt;
            return (topOffset, effHeight);
        }

        /// <summary>
        /// Pure-managed straight stair run geometry calculator supporting both explicit
        /// <c>start</c>+<c>end</c> and shorthand <c>start</c>+<c>angle_deg</c>+<c>length</c>
        /// (falling back to <c>(riserCount - 1) * treadDepthFt</c> when length is omitted).
        /// Always outputs a horizontal location path at Z = <paramref name="runBaseElevFt"/>.
        /// </summary>
        internal static StairRunGeometryResult ComputeStairRunGeometry(
            (double X, double Y, double Z) startFt,
            (double X, double Y, double Z)? endFt,
            double? angleDeg,
            double? lengthFt,
            double? widthFt,
            double defaultWidthFt,
            double treadDepthFt,
            int riserCount,
            double runBaseElevFt)
        {
            double effWidth = (widthFt.HasValue && widthFt.Value > 1e-4)
                ? widthFt.Value
                : (defaultWidthFt > 1e-4 ? defaultWidthFt : (1200.0 / 304.8));
            double effTread = treadDepthFt > 1e-4 ? treadDepthFt : (280.0 / 304.8);
            int effRisers = Math.Max(2, riserCount);

            double sx = startFt.X;
            double sy = startFt.Y;
            double ex, ey, runLen, dx, dy;

            if (endFt.HasValue)
            {
                ex = endFt.Value.X;
                ey = endFt.Value.Y;
                double vx = ex - sx;
                double vy = ey - sy;
                runLen = Math.Sqrt(vx * vx + vy * vy);
                if (runLen < 1e-6)
                    throw new ArgumentException("Stair run start and end points coincide in XY.");
                dx = vx / runLen;
                dy = vy / runLen;
            }
            else
            {
                double rad = (angleDeg ?? 0.0) * Math.PI / 180.0;
                dx = Math.Cos(rad);
                dy = Math.Sin(rad);
                runLen = (lengthFt.HasValue && lengthFt.Value > 1e-4)
                    ? lengthFt.Value
                    : Math.Max(1, effRisers - 1) * effTread;
                ex = sx + dx * runLen;
                ey = sy + dy * runLen;
            }

            return new StairRunGeometryResult
            {
                StartFt = (sx, sy, runBaseElevFt),
                EndFt = (ex, ey, runBaseElevFt),
                RunLengthFt = runLen,
                WidthFt = effWidth,
                DirX = dx,
                DirY = dy
            };
        }

        private static double NarrowestStairRunFt(BimBuildContext b, Dictionary<string, object> el, double defaultWidthFt)
        {
            double width = defaultWidthFt;
            if (el.TryGetValue("runs", out var runsObj) && runsObj is IList<object> runs)
            {
                foreach (var run in runs.OfType<Dictionary<string, object>>())
                {
                    if (TryGetOptionalDouble(run, "width") is double w && w > 0.0)
                        width = Math.Min(width, b.Ctx.ToFeet(w));
                }
            }
            return width;
        }

        /// <summary>
        /// Height of a run or a landing above the stairs base. The IR elevation is absolute, like the Z of its points;
        /// files that carry a height above the base instead are recognised by the numbers.
        /// </summary>
        private static double RelativeStairElevationFt(
            BimBuildContext b,
            double rawElev,
            Dictionary<string, object> part,
            string pointsKey,
            double stairsBaseZFt,
            double stairsHeightFt)
        {
            const double tolFt = 1.0 / 304.8;
            double absoluteFt = b.Ctx.ToRevitXyz(new List<object> { 0.0, 0.0, rawElev }).Z;
            if (absoluteFt >= stairsBaseZFt - tolFt &&
                part.TryGetValue(pointsKey, out var points) &&
                FirstPointZ(points) is double pointZ &&
                Math.Abs(b.Ctx.ToFeet(pointZ - rawElev)) < tolFt)
                return Math.Max(0.0, absoluteFt - stairsBaseZFt);
            return ComputeRelativeStairElevationFt(b.Ctx.ToFeet(rawElev), stairsBaseZFt, stairsHeightFt);
        }

        /// <summary>Z of the first point of a point, a list of points or a list of curves.</summary>
        internal static double? FirstPointZ(object value)
        {
            if (value is Dictionary<string, object> curve)
                return curve.TryGetValue("start", out var start) ? FirstPointZ(start) : null;
            if (!(value is IList<object> list) || list.Count == 0)
                return null;
            if (list[0] is IList<object> || list[0] is Dictionary<string, object>)
                return FirstPointZ(list[0]);
            if (list.Count != 3)
                return null;
            try { return Convert.ToDouble(list[2]); }
            catch { return null; }
        }

        /// <summary>
        /// Side profile of a monolithic flight: distance along the run and height above its base. The last riser
        /// belongs to the landing or the floor above, so a flight of N risers has N-1 treads (same body as bimmux-geom).
        /// </summary>
        internal static List<(double S, double Z)> ComputeStairFlightProfileFt(
            double lengthFt,
            int riserCount,
            double riserFt,
            double waistFt)
        {
            int treads = Math.Max(1, riserCount - 1);
            double treadFt = lengthFt / treads;
            double topFt = riserFt * treads;
            double cosPitch = lengthFt / Math.Sqrt(lengthFt * lengthFt + topFt * topFt);
            double waistVerticalFt = Math.Min(waistFt / Math.Max(cosPitch, 0.35), waistFt * 2.8);

            var profile = new List<(double S, double Z)> { (0.0, 0.0) };
            for (int i = 0; i < treads; i++)
            {
                profile.Add((i * treadFt, (i + 1) * riserFt));
                profile.Add(((i + 1) * treadFt, (i + 1) * riserFt));
            }
            double footFt = waistVerticalFt * lengthFt / topFt;
            if (footFt < lengthFt - 1.0 / 304.8)
            {
                profile.Add((lengthFt, Math.Max(topFt - waistVerticalFt, 1.0 / 304.8)));
                profile.Add((footFt, 0.0));
            }
            else
            {
                profile.Add((lengthFt, 0.0));
            }
            return profile;
        }

        internal static double ComputeRelativeStairElevationFt(
            double rawElevFt,
            double stairsBaseZFt,
            double stairsHeightFt)
        {
            // The base read back from Revit differs from the IR value by rounding.
            if (stairsBaseZFt > 1e-4 && rawElevFt > stairsHeightFt + 1e-4 && rawElevFt >= stairsBaseZFt - 1e-3)
                return Math.Max(0.0, rawElevFt - stairsBaseZFt);
            return Math.Max(0.0, rawElevFt);
        }

        internal static string SelectRampRepresentation(Dictionary<string, object> el)
        {
            if (el == null) return "sloped_floor";
            var explicitRep = (JsonCodec.GetString(el, "representation", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            if (explicitRep == "direct_shape") return "direct_shape";
            if (explicitRep == "sloped_floor") return "sloped_floor";

            if (el.TryGetValue("runs", out var runsObj) && runsObj is IList<object> runsList && runsList.Count > 1)
                return "direct_shape";
            if (el.TryGetValue("landings", out var landObj) && landObj is IList<object> landList && landList.Count > 0)
                return "direct_shape";
            if (el.TryGetValue("curve", out var curveObj) && curveObj is Dictionary<string, object> curveDict)
            {
                var cType = (JsonCodec.GetString(curveDict, "type", "line") ?? "line").Trim().ToLowerInvariant();
                if (cType != "line")
                    return "direct_shape";
            }

            return "sloped_floor";
        }

        /// <summary>
        /// Pure-managed ramp boundary and slope calculation.
        /// Computes the closed rectangular horizontal boundary from centerline <paramref name="curveStartFt"/> ->
        /// <paramref name="curveEndFt"/> and <paramref name="widthFt"/> (when no explicit boundary is provided),
        /// places the horizontal slope arrow tail on the lower boundary edge pointing upslope, and computes
        /// <see cref="RampGeometrySpec.SlopeTan"/> = <c>rise / run</c> (the exact tangent ratio expected by
        /// Revit's <c>Floor.Create(..., slopeArrow, slope)</c>).
        /// </summary>
        internal static RampGeometrySpec ComputeRampBoundaryAndSlope(
            (double X, double Y, double Z)? curveStartFt,
            (double X, double Y, double Z)? curveEndFt,
            double widthFt,
            double baseLevelElevFt,
            double baseOffsetFt,
            double? topLevelElevFt,
            double? explicitHeightFt,
            double? explicitSlopeTan,
            IReadOnlyList<(double X, double Y)> explicitBoundaryVerticesFt = null,
            ((double X, double Y) Tail, (double X, double Y) Head)? explicitSlopeArrowFt = null)
        {
            var spec = new RampGeometrySpec
            {
                BaseOffsetFt = baseOffsetFt
            };

            (double X, double Y) tail;
            (double X, double Y) head;
            double? curveDeltaZ = null;

            if (explicitBoundaryVerticesFt != null && explicitBoundaryVerticesFt.Count >= 3)
            {
                for (int i = 0; i < explicitBoundaryVerticesFt.Count; i++)
                {
                    var a = explicitBoundaryVerticesFt[i];
                    var c = explicitBoundaryVerticesFt[(i + 1) % explicitBoundaryVerticesFt.Count];
                    spec.BoundaryEdgesFt.Add((a, c));
                }

                if (explicitSlopeArrowFt.HasValue)
                {
                    tail = explicitSlopeArrowFt.Value.Tail;
                    head = explicitSlopeArrowFt.Value.Head;
                }
                else if (curveStartFt.HasValue && curveEndFt.HasValue)
                {
                    tail = (curveStartFt.Value.X, curveStartFt.Value.Y);
                    head = (curveEndFt.Value.X, curveEndFt.Value.Y);
                    curveDeltaZ = curveEndFt.Value.Z - curveStartFt.Value.Z;
                }
                else
                {
                    // Derive slope arrow from the longest boundary edge direction, anchored at a boundary midpoint
                    int bestIdx = 0;
                    double bestLen = -1.0;
                    for (int i = 0; i < spec.BoundaryEdgesFt.Count; i++)
                    {
                        var e = spec.BoundaryEdgesFt[i];
                        double len = Math.Sqrt(Math.Pow(e.End.X - e.Start.X, 2) + Math.Pow(e.End.Y - e.Start.Y, 2));
                        if (len > bestLen)
                        {
                            bestLen = len;
                            bestIdx = i;
                        }
                    }
                    var longest = spec.BoundaryEdgesFt[bestIdx];
                    tail = longest.Start;
                    head = longest.End;
                }
            }
            else if (curveStartFt.HasValue && curveEndFt.HasValue)
            {
                double sx = curveStartFt.Value.X;
                double sy = curveStartFt.Value.Y;
                double ex = curveEndFt.Value.X;
                double ey = curveEndFt.Value.Y;
                curveDeltaZ = curveEndFt.Value.Z - curveStartFt.Value.Z;

                double vx = ex - sx;
                double vy = ey - sy;
                double len = Math.Sqrt(vx * vx + vy * vy);
                if (len < 1e-6)
                    throw new ArgumentException("Ramp centerline curve has zero horizontal length.");

                double dx = vx / len;
                double dy = vy / len;
                // Right-hand perpendicular in XY: (dy, -dx)
                double rx = dy;
                double ry = -dx;
                double halfW = (widthFt > 1e-4 ? widthFt : (1500.0 / 304.8)) * 0.5;

                // CCW rectangle: p0 (start-right) -> p1 (end-right) -> p2 (end-left) -> p3 (start-left)
                var p0 = (sx + rx * halfW, sy + ry * halfW);
                var p1 = (ex + rx * halfW, ey + ry * halfW);
                var p2 = (ex - rx * halfW, ey - ry * halfW);
                var p3 = (sx - rx * halfW, sy - ry * halfW);

                spec.BoundaryEdgesFt.Add((p0, p1));
                spec.BoundaryEdgesFt.Add((p1, p2));
                spec.BoundaryEdgesFt.Add((p2, p3));
                spec.BoundaryEdgesFt.Add((p3, p0));

                if (explicitSlopeArrowFt.HasValue)
                {
                    tail = explicitSlopeArrowFt.Value.Tail;
                    head = explicitSlopeArrowFt.Value.Head;
                }
                else
                {
                    // Tail lies exactly on boundary edge p3->p0 (midpoint = curve start); head on p1->p2 (curve end).
                    tail = (sx, sy);
                    head = (ex, ey);
                }
            }
            else
            {
                throw new ArgumentException("Ramp requires either 'curve' or 'boundary' (or 'runs').");
            }

            double runLen = Math.Sqrt(Math.Pow(head.X - tail.X, 2) + Math.Pow(head.Y - tail.Y, 2));
            if (runLen < 1e-6)
                throw new ArgumentException("Ramp slope arrow has zero horizontal length.");

            double riseFt;
            double slopeTan;
            if (explicitHeightFt.HasValue)
            {
                riseFt = explicitHeightFt.Value;
                slopeTan = riseFt / runLen;
            }
            else if (topLevelElevFt.HasValue)
            {
                riseFt = topLevelElevFt.Value - (baseLevelElevFt + baseOffsetFt);
                slopeTan = riseFt / runLen;
            }
            else if (explicitSlopeTan.HasValue)
            {
                slopeTan = explicitSlopeTan.Value;
                riseFt = slopeTan * runLen;
            }
            else if (curveDeltaZ.HasValue && Math.Abs(curveDeltaZ.Value) > 1e-5)
            {
                riseFt = curveDeltaZ.Value;
                slopeTan = riseFt / runLen;
            }
            else
            {
                slopeTan = 1.0 / 12.0;
                riseFt = slopeTan * runLen;
            }

            spec.SlopeArrowTailFt = tail;
            spec.SlopeArrowHeadFt = head;
            spec.RunLengthFt = runLen;
            spec.RiseFt = riseFt;
            spec.SlopeTan = slopeTan;
            spec.SlopeAngleRad = Math.Atan2(riseFt, runLen);
            return spec;
        }

        internal sealed class PulledRampGeometry
        {
            public (double X, double Y, double Z) StartFt { get; set; }
            public (double X, double Y, double Z) EndFt { get; set; }
            public double RunLengthFt { get; set; }
            public double WidthFt { get; set; }
            public double HeightFt { get; set; }
            public double SlopeTan { get; set; }
            public double EffectiveBaseOffsetFt { get; set; }
            public bool IsRectangle { get; set; }
        }

        /// <summary>
        /// Resolves a Revit floor slope arrow's tail elevation (feet) and signed tangent slope
        /// (<c>rise / run</c> along Tail -> Head) from <c>SPECIFY_SLOPE_OR_OFFSET</c>, <c>ROOF_SLOPE</c>,
        /// and head/tail elevation offsets.
        /// </summary>
        internal static (double TailZFt, double SlopeTan) ResolveSlopeArrowSlopeAndTailZ(
            int? specifySlopeOrOffset,
            double? arrowRoofSlope,
            double? floorRoofSlope,
            double tailBaseZFt,
            double headBaseZFt,
            double tailHeightOffsetFt,
            double headHeightOffsetFt,
            double arrowLenXyFt)
        {
            double tailZFt = tailBaseZFt + tailHeightOffsetFt;
            double headZFt = headBaseZFt + headHeightOffsetFt;

            // SPECIFY_SLOPE_OR_OFFSET == 0 -> "Height at Tail" (head/tail offsets drive the slope)
            if (specifySlopeOrOffset == 0)
            {
                double offsetSlope = arrowLenXyFt > 1e-6 ? (headZFt - tailZFt) / arrowLenXyFt : 0.0;
                if (Math.Abs(offsetSlope) > 1e-9)
                    return (tailZFt, offsetSlope);
            }

            // SPECIFY_SLOPE_OR_OFFSET == 1 -> "Slope" (ROOF_SLOPE drives the slope)
            if (arrowRoofSlope.HasValue && Math.Abs(arrowRoofSlope.Value) > 1e-9)
                return (tailZFt, arrowRoofSlope.Value);

            if (arrowLenXyFt > 1e-6)
            {
                double offsetSlope = (headZFt - tailZFt) / arrowLenXyFt;
                if (Math.Abs(offsetSlope) > 1e-9)
                    return (tailZFt, offsetSlope);
            }

            if (floorRoofSlope.HasValue && Math.Abs(floorRoofSlope.Value) > 1e-9)
                return (tailZFt, floorRoofSlope.Value);

            return (tailZFt, 0.0);
        }

        /// <summary>
        /// Pure-managed extraction of ramp <c>start</c>, <c>end</c>, <c>width</c>, <c>height</c>,
        /// <c>slope</c>, effective <c>base_offset</c>, and rectangle classification from a sloped
        /// floor's boundary polygon and slope arrow.
        /// Always orients <c>StartFt -> EndFt</c> uphill (<c>SlopeTan &gt; 0</c>, <c>HeightFt &gt; 0</c>).
        /// </summary>
        internal static PulledRampGeometry ExtractPulledRampGeometry(
            IReadOnlyList<(double X, double Y)> boundaryVerticesFt,
            bool allEdgesStraight,
            (double X, double Y) arrowTailFt,
            (double X, double Y) arrowHeadFt,
            double tailZFt,
            double signedSlopeTan,
            double levelElevFt)
        {
            if (boundaryVerticesFt == null || boundaryVerticesFt.Count < 3)
                return null;

            double vx = arrowHeadFt.X - arrowTailFt.X;
            double vy = arrowHeadFt.Y - arrowTailFt.Y;
            double arrowLen = Math.Sqrt(vx * vx + vy * vy);
            if (arrowLen < 1e-6 || Math.Abs(signedSlopeTan) < 1e-9)
                return null;

            double ux = vx / arrowLen;
            double uy = vy / arrowLen;
            double dx = signedSlopeTan >= 0.0 ? ux : -ux;
            double dy = signedSlopeTan >= 0.0 ? uy : -uy;
            double absSlope = Math.Abs(signedSlopeTan);

            // Right-hand perpendicular in XY: (dy, -dx)
            double rx = dy;
            double ry = -dx;

            double sMin = double.PositiveInfinity, sMax = double.NegativeInfinity;
            double tMin = double.PositiveInfinity, tMax = double.NegativeInfinity;
            var projected = new List<(double S, double T)>(boundaryVerticesFt.Count);
            foreach (var v in boundaryVerticesFt)
            {
                double px = v.X - arrowTailFt.X;
                double py = v.Y - arrowTailFt.Y;
                double s = px * dx + py * dy;
                double t = px * rx + py * ry;
                projected.Add((s, t));
                if (s < sMin) sMin = s;
                if (s > sMax) sMax = s;
                if (t < tMin) tMin = t;
                if (t > tMax) tMax = t;
            }

            double runLen = sMax - sMin;
            double width = tMax - tMin;
            if (runLen < 1e-5 || width < 1e-5)
                return null;

            double tMid = (tMin + tMax) * 0.5;
            double startX = arrowTailFt.X + sMin * dx + tMid * rx;
            double startY = arrowTailFt.Y + sMin * dy + tMid * ry;
            double endX = arrowTailFt.X + sMax * dx + tMid * rx;
            double endY = arrowTailFt.Y + sMax * dy + tMid * ry;

            // Top surface elevation at any point p is tailZFt + absSlope * ((p - tail) . d).
            double zStart = tailZFt + absSlope * sMin;
            double zEnd = tailZFt + absSlope * sMax;
            double height = zEnd - zStart;

            bool isRect = allEdgesStraight && IsAlignedRampRectangle(projected, sMin, sMax, tMin, tMax);

            return new PulledRampGeometry
            {
                StartFt = (startX, startY, zStart),
                EndFt = (endX, endY, zEnd),
                RunLengthFt = runLen,
                WidthFt = width,
                HeightFt = height,
                SlopeTan = absSlope,
                EffectiveBaseOffsetFt = zStart - levelElevFt,
                IsRectangle = isRect
            };
        }

        private static bool IsAlignedRampRectangle(
            List<(double S, double T)> projected,
            double sMin,
            double sMax,
            double tMin,
            double tMax)
        {
            const double dupTol = 1e-5;
            const double colTol = 0.5 / 304.8; // 0.5 mm
            const double cornerTol = 1.0 / 304.8; // 1.0 mm

            // 1. Remove consecutive duplicates (including closing duplicate)
            var clean = new List<(double S, double T)>(projected.Count);
            foreach (var p in projected)
            {
                if (clean.Count == 0 ||
                    Math.Sqrt(Math.Pow(p.S - clean[clean.Count - 1].S, 2) + Math.Pow(p.T - clean[clean.Count - 1].T, 2)) > dupTol)
                {
                    clean.Add(p);
                }
            }
            while (clean.Count > 1 &&
                   Math.Sqrt(Math.Pow(clean[0].S - clean[clean.Count - 1].S, 2) + Math.Pow(clean[0].T - clean[clean.Count - 1].T, 2)) <= dupTol)
            {
                clean.RemoveAt(clean.Count - 1);
            }
            if (clean.Count < 4)
                return false;

            // 2. Simplify collinear consecutive vertices
            var corners = new List<(double S, double T)>(clean.Count);
            int n = clean.Count;
            for (int i = 0; i < n; i++)
            {
                var prev = clean[(i - 1 + n) % n];
                var curr = clean[i];
                var next = clean[(i + 1) % n];
                double chordS = next.S - prev.S;
                double chordT = next.T - prev.T;
                double chordLen = Math.Sqrt(chordS * chordS + chordT * chordT);
                if (chordLen > dupTol)
                {
                    double perpDist = Math.Abs((curr.S - prev.S) * chordT - (curr.T - prev.T) * chordS) / chordLen;
                    double dot = (curr.S - prev.S) * chordS + (curr.T - prev.T) * chordT;
                    if (perpDist <= colTol && dot >= -colTol * chordLen && dot <= chordLen * chordLen + colTol * chordLen)
                        continue;
                }
                corners.Add(curr);
            }

            if (corners.Count != 4)
                return false;

            // 3. Every corner must land on one of the 4 distinct (sMin/sMax, tMin/tMax) corners
            int mask = 0;
            foreach (var c in corners)
            {
                bool atSMin = Math.Abs(c.S - sMin) <= cornerTol;
                bool atSMax = Math.Abs(c.S - sMax) <= cornerTol;
                bool atTMin = Math.Abs(c.T - tMin) <= cornerTol;
                bool atTMax = Math.Abs(c.T - tMax) <= cornerTol;
                if ((!atSMin && !atSMax) || (!atTMin && !atTMax))
                    return false;
                int bit = (atSMax ? 1 : 0) | (atTMax ? 2 : 0);
                mask |= (1 << bit);
            }
            return mask == 0b1111;
        }

        /// <summary>
        /// Checks whether a DirectShape ramp's current bounding box still matches the size recorded when
        /// bimmux built it (rejecting rotations or geometry replacements) and outputs any pure translation delta.
        /// </summary>
        internal static bool TryComputeRampSpecTranslationDelta(
            (double X, double Y, double Z) storedMinFt,
            (double X, double Y, double Z) storedMaxFt,
            (double X, double Y, double Z) currentMinFt,
            (double X, double Y, double Z) currentMaxFt,
            out (double X, double Y, double Z) deltaFt)
        {
            const double sizeTolFt = 3.0 / 304.8; // 3 mm tolerance for triangulation/bbox rounding
            double sx0 = storedMaxFt.X - storedMinFt.X;
            double sy0 = storedMaxFt.Y - storedMinFt.Y;
            double sz0 = storedMaxFt.Z - storedMinFt.Z;
            double sx1 = currentMaxFt.X - currentMinFt.X;
            double sy1 = currentMaxFt.Y - currentMinFt.Y;
            double sz1 = currentMaxFt.Z - currentMinFt.Z;

            if (Math.Abs(sx1 - sx0) > sizeTolFt || Math.Abs(sy1 - sy0) > sizeTolFt || Math.Abs(sz1 - sz0) > sizeTolFt)
            {
                deltaFt = (0.0, 0.0, 0.0);
                return false;
            }

            double cx0 = (storedMinFt.X + storedMaxFt.X) * 0.5;
            double cy0 = (storedMinFt.Y + storedMaxFt.Y) * 0.5;
            double cz0 = (storedMinFt.Z + storedMaxFt.Z) * 0.5;
            double cx1 = (currentMinFt.X + currentMaxFt.X) * 0.5;
            double cy1 = (currentMinFt.Y + currentMaxFt.Y) * 0.5;
            double cz1 = (currentMinFt.Z + currentMaxFt.Z) * 0.5;

            deltaFt = (cx1 - cx0, cy1 - cy0, cz1 - cz0);
            return true;
        }

        private static List<object> PointFtToList(double x, double y, double z) =>
            new List<object> { x, y, z };

        private static bool TryReadStoredPointFt(object obj, out (double X, double Y, double Z) pt)
        {
            if (obj is IList<object> list && list.Count == 3)
            {
                try
                {
                    pt = (Convert.ToDouble(list[0]), Convert.ToDouble(list[1]), Convert.ToDouble(list[2]));
                    return true;
                }
                catch { }
            }
            pt = (0.0, 0.0, 0.0);
            return false;
        }

        private static Dictionary<string, object> SerializeRevitCurveFt(Curve c, double? startZOverride = null, double? endZOverride = null)
        {
            if (c == null) return null;
            var p0 = c.GetEndPoint(0);
            var p1 = c.GetEndPoint(1);
            double z0 = startZOverride ?? p0.Z;
            double z1 = endZOverride ?? p1.Z;

            if (c is Line)
            {
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "line",
                    ["start"] = PointFtToList(p0.X, p0.Y, z0),
                    ["end"] = PointFtToList(p1.X, p1.Y, z1)
                };
            }
            if (c is Arc arc)
            {
                var pm = arc.Evaluate(0.5, true);
                double zm = (startZOverride.HasValue && endZOverride.HasValue) ? (z0 + z1) * 0.5 : pm.Z;
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "arc",
                    ["start"] = PointFtToList(p0.X, p0.Y, z0),
                    ["mid"] = PointFtToList(pm.X, pm.Y, zm),
                    ["end"] = PointFtToList(p1.X, p1.Y, z1)
                };
            }
            var tess = c.Tessellate();
            var pts = new List<object>(tess.Count);
            int last = Math.Max(1, tess.Count - 1);
            for (int i = 0; i < tess.Count; i++)
            {
                double zi = (startZOverride.HasValue && endZOverride.HasValue)
                    ? z0 + (z1 - z0) * ((double)i / last)
                    : tess[i].Z;
                pts.Add(PointFtToList(tess[i].X, tess[i].Y, zi));
            }
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "nurbs",
                ["points"] = pts
            };
        }

        private static Dictionary<string, object> DecodeStoredCurveFt(
            Dictionary<string, object> stored,
            (double X, double Y, double Z) deltaFt,
            Func<(double X, double Y, double Z), List<object>> toDocXyz)
        {
            if (stored == null) return null;
            string cType = (JsonCodec.GetString(stored, "type", "line") ?? "line").Trim().ToLowerInvariant();
            List<object> Xf((double X, double Y, double Z) p) =>
                toDocXyz((p.X + deltaFt.X, p.Y + deltaFt.Y, p.Z + deltaFt.Z));

            if (cType == "arc" &&
                TryReadStoredPointFt(stored.TryGetValue("start", out var asObj) ? asObj : null, out var aStart) &&
                TryReadStoredPointFt(stored.TryGetValue("mid", out var amObj) ? amObj : null, out var aMid) &&
                TryReadStoredPointFt(stored.TryGetValue("end", out var aeObj) ? aeObj : null, out var aEnd))
            {
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "arc",
                    ["start"] = Xf(aStart),
                    ["mid"] = Xf(aMid),
                    ["end"] = Xf(aEnd)
                };
            }

            if (cType == "nurbs" && stored.TryGetValue("points", out var ptsObj) && ptsObj is IList<object> rawPts)
            {
                var outPts = new List<object>(rawPts.Count);
                foreach (var item in rawPts)
                {
                    if (TryReadStoredPointFt(item, out var p))
                        outPts.Add(Xf(p));
                }
                if (outPts.Count >= 2)
                {
                    return new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["type"] = "nurbs",
                        ["points"] = outPts
                    };
                }
            }

            if (TryReadStoredPointFt(stored.TryGetValue("start", out var lsObj) ? lsObj : null, out var lStart) &&
                TryReadStoredPointFt(stored.TryGetValue("end", out var leObj) ? leObj : null, out var lEnd))
            {
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "line",
                    ["start"] = Xf(lStart),
                    ["end"] = Xf(lEnd)
                };
            }

            return null;
        }

        /// <summary>
        /// Pure decoder converting a stored DirectShape ramp specification (Revit internal feet) into Scene IR fields
        /// in document units. Returns false when the stored spec is invalid or empty.
        /// </summary>
        internal static bool DecodeDirectShapeRampSpecToFields(
            Dictionary<string, object> spec,
            (double X, double Y, double Z) deltaFt,
            Func<(double X, double Y, double Z), List<object>> toDocXyz,
            Func<double, double> fromFeet,
            Dictionary<string, object> fields)
        {
            if (spec == null || fields == null || toDocXyz == null || fromFeet == null)
                return false;

            List<object> Xf((double X, double Y, double Z) p) =>
                toDocXyz((p.X + deltaFt.X, p.Y + deltaFt.Y, p.Z + deltaFt.Z));

            object ElevDoc(double zFt) => toDocXyz((0.0, 0.0, zFt + deltaFt.Z))[2];

            bool hasAnyGeometry = false;

            string lvl = JsonCodec.GetString(spec, "level");
            if (!string.IsNullOrEmpty(lvl))
                fields["level"] = lvl;

            string topLvl = JsonCodec.GetString(spec, "top_level");
            if (!string.IsNullOrEmpty(topLvl))
                fields["top_level"] = topLvl;

            string typeName = JsonCodec.GetString(spec, "type_name");
            if (!string.IsNullOrEmpty(typeName))
                fields["type_name"] = typeName;

            string mat = JsonCodec.GetString(spec, "material");
            if (!string.IsNullOrEmpty(mat))
                fields["material"] = mat;

            if (TryGetOptionalDouble(spec, "base_offset_ft") is double boFt)
                fields["base_offset"] = fromFeet(boFt + deltaFt.Z);
            if (TryGetOptionalDouble(spec, "top_offset_ft") is double toFt)
                fields["top_offset"] = fromFeet(toFt);
            if (TryGetOptionalDouble(spec, "width_ft") is double wFt && wFt > 1e-6)
                fields["width"] = fromFeet(wFt);
            if (TryGetOptionalDouble(spec, "thickness_ft") is double tFt && tFt > 1e-6)
                fields["thickness"] = fromFeet(tFt);
            if (TryGetOptionalDouble(spec, "height_ft") is double hFt && hFt > 1e-6)
                fields["height"] = fromFeet(hFt);
            if (TryGetOptionalDouble(spec, "slope") is double slope && slope > 1e-6)
                fields["slope"] = Math.Round(slope, 6);
            if (JsonCodec.GetBool(spec, "solid", false))
                fields["solid"] = true;

            if (spec.TryGetValue("runs", out var runsObj) && runsObj is IList<object> rawRuns && rawRuns.Count > 0)
            {
                var outRuns = new List<object>(rawRuns.Count);
                foreach (var rDict in rawRuns.OfType<Dictionary<string, object>>())
                {
                    var outRun = new Dictionary<string, object>(StringComparer.Ordinal);
                    string rType = JsonCodec.GetString(rDict, "type");
                    if (!string.IsNullOrEmpty(rType))
                        outRun["type"] = rType;
                    if (TryGetOptionalDouble(rDict, "width_ft") is double rwFt && rwFt > 1e-6)
                        outRun["width"] = fromFeet(rwFt);
                    if (TryGetOptionalDouble(rDict, "thickness_ft") is double rtFt && rtFt > 1e-6)
                        outRun["thickness"] = fromFeet(rtFt);
                    if (TryGetOptionalDouble(rDict, "base_elevation_ft") is double rBaseFt)
                        outRun["base_elevation"] = ElevDoc(rBaseFt);
                    if (TryGetOptionalDouble(rDict, "height_ft") is double rhFt && rhFt > 1e-6)
                        outRun["height"] = fromFeet(rhFt);
                    if (TryGetOptionalDouble(rDict, "slope") is double rSlope && rSlope > 1e-6)
                        outRun["slope"] = Math.Round(rSlope, 6);
                    if (rDict.TryGetValue("curve", out var rcObj) && rcObj is Dictionary<string, object> rcDict)
                    {
                        var decodedCurve = DecodeStoredCurveFt(rcDict, deltaFt, toDocXyz);
                        if (decodedCurve != null)
                            outRun["curve"] = decodedCurve;
                    }
                    if (TryReadStoredPointFt(rDict.TryGetValue("start_ft", out var rsObj) ? rsObj : null, out var rStart))
                        outRun["start"] = Xf(rStart);
                    if (TryReadStoredPointFt(rDict.TryGetValue("end_ft", out var reObj) ? reObj : null, out var rEnd))
                        outRun["end"] = Xf(rEnd);

                    if (outRun.ContainsKey("curve") || (outRun.ContainsKey("start") && outRun.ContainsKey("end")))
                        outRuns.Add(outRun);
                }
                if (outRuns.Count > 0)
                {
                    fields["runs"] = outRuns;
                    hasAnyGeometry = true;
                }
            }

            if (spec.TryGetValue("landings", out var landObj) && landObj is IList<object> rawLandings && rawLandings.Count > 0)
            {
                var outLandings = new List<object>(rawLandings.Count);
                foreach (var lDict in rawLandings.OfType<Dictionary<string, object>>())
                {
                    if (!lDict.TryGetValue("boundary", out var lbObj) || !(lbObj is IList<object> rawLb) || rawLb.Count < 3)
                        continue;
                    var outLoop = new List<object>(rawLb.Count);
                    foreach (var cDict in rawLb.OfType<Dictionary<string, object>>())
                    {
                        var decoded = DecodeStoredCurveFt(cDict, deltaFt, toDocXyz);
                        if (decoded != null)
                            outLoop.Add(decoded);
                    }
                    if (outLoop.Count < 3) continue;

                    var outLanding = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["boundary"] = outLoop
                    };
                    if (TryGetOptionalDouble(lDict, "elevation_ft") is double leFt)
                        outLanding["elevation"] = ElevDoc(leFt);
                    if (TryGetOptionalDouble(lDict, "thickness_ft") is double ltFt && ltFt > 1e-6)
                        outLanding["thickness"] = fromFeet(ltFt);
                    outLandings.Add(outLanding);
                }
                if (outLandings.Count > 0)
                    fields["landings"] = outLandings;
            }

            if (spec.TryGetValue("curve", out var topCurveObj) && topCurveObj is Dictionary<string, object> topCurveDict)
            {
                var decoded = DecodeStoredCurveFt(topCurveDict, deltaFt, toDocXyz);
                if (decoded != null)
                {
                    fields["curve"] = decoded;
                    hasAnyGeometry = true;
                }
            }
            if (TryReadStoredPointFt(spec.TryGetValue("start_ft", out var sObj) ? sObj : null, out var startPt))
            {
                fields["start"] = Xf(startPt);
                hasAnyGeometry = true;
            }
            if (TryReadStoredPointFt(spec.TryGetValue("end_ft", out var eObj) ? eObj : null, out var endPt))
                fields["end"] = Xf(endPt);

            if (spec.TryGetValue("boundary", out var bndObj) && bndObj is IList<object> rawBnd && rawBnd.Count >= 3)
            {
                var outBnd = new List<object>(rawBnd.Count);
                foreach (var cDict in rawBnd.OfType<Dictionary<string, object>>())
                {
                    var decoded = DecodeStoredCurveFt(cDict, deltaFt, toDocXyz);
                    if (decoded != null)
                        outBnd.Add(decoded);
                }
                if (outBnd.Count >= 3)
                {
                    fields["boundary"] = outBnd;
                    hasAnyGeometry = true;
                }
            }

            return hasAnyGeometry;
        }

        private static bool TryComputeGeometryBoundsFt(
            DirectShape ds,
            IList<GeometryObject> geoms,
            out (double X, double Y, double Z) minFt,
            out (double X, double Y, double Z) maxFt)
        {
            try
            {
                var bb = ds?.get_BoundingBox(null);
                if (bb != null)
                {
                    minFt = (bb.Min.X, bb.Min.Y, bb.Min.Z);
                    maxFt = (bb.Max.X, bb.Max.Y, bb.Max.Z);
                    return true;
                }
            }
            catch { }

            double x0 = double.PositiveInfinity, y0 = double.PositiveInfinity, z0 = double.PositiveInfinity;
            double x1 = double.NegativeInfinity, y1 = double.NegativeInfinity, z1 = double.NegativeInfinity;
            bool any = false;
            if (geoms != null)
            {
                foreach (var g in geoms)
                {
                    BoundingBoxXYZ gbb = null;
                    try
                    {
                        if (g is Solid s) gbb = s.GetBoundingBox();
                    }
                    catch { }
                    if (gbb == null) continue;
                    var t = gbb.Transform ?? Transform.Identity;
                    var corners = new[]
                    {
                        new XYZ(gbb.Min.X, gbb.Min.Y, gbb.Min.Z),
                        new XYZ(gbb.Max.X, gbb.Min.Y, gbb.Min.Z),
                        new XYZ(gbb.Min.X, gbb.Max.Y, gbb.Min.Z),
                        new XYZ(gbb.Max.X, gbb.Max.Y, gbb.Min.Z),
                        new XYZ(gbb.Min.X, gbb.Min.Y, gbb.Max.Z),
                        new XYZ(gbb.Max.X, gbb.Min.Y, gbb.Max.Z),
                        new XYZ(gbb.Min.X, gbb.Max.Y, gbb.Max.Z),
                        new XYZ(gbb.Max.X, gbb.Max.Y, gbb.Max.Z)
                    };
                    foreach (var c in corners)
                    {
                        var p = t.OfPoint(c);
                        if (p.X < x0) x0 = p.X; if (p.X > x1) x1 = p.X;
                        if (p.Y < y0) y0 = p.Y; if (p.Y > y1) y1 = p.Y;
                        if (p.Z < z0) z0 = p.Z; if (p.Z > z1) z1 = p.Z;
                        any = true;
                    }
                }
            }
            minFt = any ? (x0, y0, z0) : (0.0, 0.0, 0.0);
            maxFt = any ? (x1, y1, z1) : (0.0, 0.0, 0.0);
            return any;
        }

        /// <summary>
        /// Pure-managed 2D cross-product side classifier for stair-hosted railings.
        /// Moving along <paramref name="stairDirXy"/> from <paramref name="stairOriginXy"/>:
        /// positive Z-cross means <c>"left"</c>, negative means <c>"right"</c>.
        /// </summary>
        internal static (string Side, double SignedCross) ClassifyRailingSide(
            (double X, double Y) stairOriginXy,
            (double X, double Y) stairDirXy,
            (double X, double Y) railingCentroidXy)
        {
            double len = Math.Sqrt(stairDirXy.X * stairDirXy.X + stairDirXy.Y * stairDirXy.Y);
            double dx = len > 1e-9 ? stairDirXy.X / len : 1.0;
            double dy = len > 1e-9 ? stairDirXy.Y / len : 0.0;
            double cross = dx * (railingCentroidXy.Y - stairOriginXy.Y) - dy * (railingCentroidXy.X - stairOriginXy.X);
            return (cross >= 0.0 ? "left" : "right", cross);
        }

        /// <summary>
        /// Pure-managed selector picking the railing matching <paramref name="requestedSide"/>
        /// (<c>"left"</c>, <c>"right"</c>, or <c>"both"</c>) and returning the remaining candidate IDs
        /// to stash in <c>PendingStairSideRailings</c> (empty when <c>"both"</c> so both sides stay).
        /// </summary>
        internal static (long ChosenId, List<(long Id, string Side)> RemainingToStash) SelectRailingForSide(
            IReadOnlyList<(long Id, double Cross)> candidates,
            string requestedSide)
        {
            if (candidates == null || candidates.Count == 0)
                throw new InvalidOperationException("No candidate stair railings were created.");

            string side = (requestedSide ?? "left").Trim().ToLowerInvariant();
            int chosenIdx = 0;

            if (candidates.Count > 1)
            {
                if (side == "right")
                {
                    double minCross = double.PositiveInfinity;
                    for (int i = 0; i < candidates.Count; i++)
                    {
                        if (candidates[i].Cross < minCross)
                        {
                            minCross = candidates[i].Cross;
                            chosenIdx = i;
                        }
                    }
                }
                else
                {
                    // "left" or "both": pick the left-most (largest positive cross) as primary
                    double maxCross = double.NegativeInfinity;
                    for (int i = 0; i < candidates.Count; i++)
                    {
                        if (candidates[i].Cross > maxCross)
                        {
                            maxCross = candidates[i].Cross;
                            chosenIdx = i;
                        }
                    }
                }
            }

            long chosenId = candidates[chosenIdx].Id;
            var remaining = new List<(long Id, string Side)>();
            if (side != "both")
            {
                for (int i = 0; i < candidates.Count; i++)
                {
                    if (i == chosenIdx) continue;
                    string remSide = candidates[i].Cross >= 0.0 ? "left" : "right";
                    // When both candidates happen to share the same sign, assign opposite side to the remainder
                    if (candidates.Count == 2 && (side == "left" || side == "right"))
                        remSide = side == "left" ? "right" : "left";
                    remaining.Add((candidates[i].Id, remSide));
                }
            }

            return (chosenId, remaining);
        }

        private static bool TryReadPointFt(CoordContext ctx, object raw, double defaultZFt, out XYZ pt)
        {
            pt = null;
            if (!(raw is IList<object> list) || list.Count < 2)
                return false;
            double x = Convert.ToDouble(list[0]);
            double y = Convert.ToDouble(list[1]);
            if (list.Count >= 3)
            {
                pt = ctx.ToRevitXyz(x, y, Convert.ToDouble(list[2]));
            }
            else
            {
                var p = ctx.ToRevitXyz(x, y, 0.0);
                pt = new XYZ(p.X, p.Y, defaultZFt);
            }
            return true;
        }

        private static StairsRunJustification ParseStairsRunJustification(string raw)
        {
            switch ((raw ?? "center").Trim().ToLowerInvariant())
            {
                case "left": return StairsRunJustification.Left;
                case "right": return StairsRunJustification.Right;
                case "left_exterior":
                case "leftexterior": return StairsRunJustification.LeftExterior;
                case "right_exterior":
                case "rightexterior": return StairsRunJustification.RightExterior;
                default: return StairsRunJustification.Center;
            }
        }

        private static Curve FlattenCurveToZ(Curve c, double zFt, double shortCurveTol)
        {
            var plane = Plane.CreateByNormalAndOrigin(XYZ.BasisZ, new XYZ(0.0, 0.0, zFt));
            return ProjectCurveOntoPlane(c, plane, shortCurveTol);
        }

        private static List<Curve> BuildFlattenedLineOrArcCurves(
            IList<object> rawCurves,
            CoordContext ctx,
            double zFt,
            double shortCurveTol)
        {
            var result = new List<Curve>();
            if (rawCurves == null) return result;
            foreach (var item in rawCurves)
            {
                if (!(item is Dictionary<string, object> cDict)) continue;
                var c = GeometryConverter.ToRevitCurve(cDict, ctx, shortCurveTol);
                var flat = FlattenCurveToZ(c, zFt, shortCurveTol);
                if (flat is Line || flat is Arc)
                {
                    result.Add(flat);
                }
                else
                {
                    // Tessellate splines into bound line segments for Revit Stairs/Railing APIs
                    var pts = flat.Tessellate();
                    for (int i = 0; i < pts.Count - 1; i++)
                    {
                        var a = new XYZ(pts[i].X, pts[i].Y, zFt);
                        var bPt = new XYZ(pts[i + 1].X, pts[i + 1].Y, zFt);
                        if (a.DistanceTo(bPt) > shortCurveTol)
                            result.Add(Line.CreateBound(a, bPt));
                    }
                }
            }
            return result;
        }

        private static CurveLoop BuildOpenOrClosedHorizontalCurveLoop(
            IList<object> rawCurves,
            CoordContext ctx,
            double zFt,
            double shortCurveTol,
            bool requireClosed)
        {
            var curves = BuildFlattenedLineOrArcCurves(rawCurves, ctx, zFt, shortCurveTol);
            if (curves.Count == 0)
                throw new ArgumentException("Curve list must contain at least one valid curve.");

            double snapTol = 1.5 / 304.8;
            int limit = requireClosed ? curves.Count : curves.Count - 1;
            for (int i = 0; i < limit; i++)
            {
                int next = (i + 1) % curves.Count;
                var endA = curves[i].GetEndPoint(1);
                var startB = curves[next].GetEndPoint(0);
                double gap = endA.DistanceTo(startB);
                if (gap > snapTol)
                {
                    double gapMm = Math.Round(UnitUtils.ConvertFromInternalUnits(gap, UnitTypeId.Millimeters), 2);
                    throw new BimmuxException(
                        "UNCLOSED_LOOP",
                        $"Curve chain has a gap of {gapMm} mm between segment {i} end and segment {next} start.",
                        hint: "Ensure consecutive curve endpoints match within 1.5 mm.",
                        retryable: false,
                        field: requireClosed ? "boundary" : "path");
                }
                if (gap > 1e-9 && gap <= snapTol && curves[next] is Line nextLine)
                {
                    var endB = nextLine.GetEndPoint(1);
                    if (endA.DistanceTo(endB) > shortCurveTol)
                        curves[next] = Line.CreateBound(endA, endB);
                }
            }

            var loop = new CurveLoop();
            foreach (var c in curves)
                loop.Append(c);
            return loop;
        }

        private static Level ResolveTopLevelForStair(BimBuildContext b, Dictionary<string, object> el, Level baseLevel, string syncKey)
        {
            var topLevelName = JsonCodec.GetString(el, "top_level");
            if (!string.IsNullOrWhiteSpace(topLevelName))
                return ResolveLevel(b, topLevelName, syncKey);

            // Pick the lowest level strictly above baseLevel
            return b.LevelsByName.Values
                .Where(l => l != null && l.IsValidObject && l.ProjectElevation > baseLevel.ProjectElevation + 1e-4)
                .OrderBy(l => l.ProjectElevation)
                .FirstOrDefault();
        }

        private static BimApplyItemResult BuildSteppedDirectShapeStairFallback(
            BimBuildContext b,
            Dictionary<string, object> el,
            TrackRecord existing,
            Level baseLevel,
            double baseOffsetFt,
            double heightFt,
            double defaultWidthFt,
            double treadDepthFt,
            int desiredRisers,
            double waistThicknessFt,
            string syncKey)
        {
            double baseZFt = baseLevel.ProjectElevation + baseOffsetFt;
            double riserHeightFt = heightFt / Math.Max(1, desiredRisers);
            var solids = new List<GeometryObject>();
            var matId = ResolveMaterialId(b, JsonCodec.GetString(el, "material"), syncKey);

            void AddStraightSteps(StairRunGeometryResult geom, int runRisers, double runBaseZ)
            {
                var right = new XYZ(geom.DirY, -geom.DirX, 0.0);
                var origin = new XYZ(geom.StartFt.X, geom.StartFt.Y, runBaseZ) - right.Multiply(geom.WidthFt * 0.5);
                var points = ComputeStairFlightProfileFt(geom.RunLengthFt, runRisers, riserHeightFt, waistThicknessFt)
                    .Select(p => new XYZ(origin.X + geom.DirX * p.S, origin.Y + geom.DirY * p.S, origin.Z + p.Z))
                    .ToList();
                var loop = new CurveLoop();
                for (int i = 0; i < points.Count; i++)
                    loop.Append(Line.CreateBound(points[i], points[(i + 1) % points.Count]));
                solids.Add(GeometryCreationUtilities.CreateExtrusionGeometry(
                    new List<CurveLoop> { loop }, right, geom.WidthFt));
            }

            if (el.TryGetValue("runs", out var runsObj) && runsObj is IList<object> runsList && runsList.Count > 0)
            {
                double curZ = baseZFt;
                int remainingRisers = desiredRisers;
                int runIdx = 0;
                foreach (var rItem in runsList.OfType<Dictionary<string, object>>())
                {
                    runIdx++;
                    int rCount = TryGetOptionalDouble(rItem, "riser_count") is double rc && rc >= 1
                        ? (int)Math.Round(rc)
                        : Math.Max(1, remainingRisers / Math.Max(1, runsList.Count - runIdx + 1));
                    remainingRisers = Math.Max(1, remainingRisers - rCount);

                    double? rawBaseElev = TryGetOptionalDouble(rItem, "base_elevation");
                    double runBaseZ = rawBaseElev.HasValue
                        ? baseZFt + RelativeStairElevationFt(b, rawBaseElev.Value, rItem, "start", baseZFt, heightFt)
                        : curZ;

                    if (TryReadPointFt(b.Ctx, rItem.TryGetValue("start", out var sObj) ? sObj : null, runBaseZ, out var sPt))
                    {
                        XYZ ePt = null;
                        if (rItem.TryGetValue("end", out var eObj))
                            TryReadPointFt(b.Ctx, eObj, runBaseZ, out ePt);
                        double? ang = TryGetOptionalDouble(rItem, "angle_deg") ?? TryGetOptionalDouble(rItem, "angle");
                        if (ang.HasValue) ang = ang.Value + b.Ctx.RotationRad * 180.0 / Math.PI;
                        double? lenFt = TryGetOptionalDouble(rItem, "length") is double lv ? (double?)b.Ctx.ToFeet(lv) : null;
                        double? wFt = TryGetOptionalDouble(rItem, "width") is double wv ? (double?)b.Ctx.ToFeet(wv) : null;

                        var g = ComputeStairRunGeometry(
                            (sPt.X, sPt.Y, sPt.Z),
                            ePt != null ? ((double, double, double)?)(ePt.X, ePt.Y, ePt.Z) : null,
                            ang,
                            lenFt,
                            wFt,
                            defaultWidthFt,
                            treadDepthFt,
                            rCount,
                            runBaseZ);
                        AddStraightSteps(g, rCount, runBaseZ);
                        curZ = runBaseZ + rCount * riserHeightFt;
                    }
                }
            }
            else if (TryReadPointFt(b.Ctx, el.TryGetValue("start", out var shStart) ? shStart : null, baseZFt, out var startPt))
            {
                XYZ endPt = null;
                if (el.TryGetValue("end", out var shEnd))
                    TryReadPointFt(b.Ctx, shEnd, baseZFt, out endPt);
                double? ang = TryGetOptionalDouble(el, "angle_deg") ?? TryGetOptionalDouble(el, "angle");
                if (ang.HasValue) ang = ang.Value + b.Ctx.RotationRad * 180.0 / Math.PI;
                double? lenFt = TryGetOptionalDouble(el, "length") is double lv ? (double?)b.Ctx.ToFeet(lv) : null;
                var g = ComputeStairRunGeometry(
                    (startPt.X, startPt.Y, startPt.Z),
                    endPt != null ? ((double, double, double)?)(endPt.X, endPt.Y, endPt.Z) : null,
                    ang,
                    lenFt,
                    defaultWidthFt,
                    defaultWidthFt,
                    treadDepthFt,
                    desiredRisers,
                    baseZFt);
                AddStraightSteps(g, desiredRisers, baseZFt);
            }

            if (el.TryGetValue("landings", out var landObj) && landObj is IList<object> landingsList)
            {
                foreach (var lDict in landingsList.OfType<Dictionary<string, object>>())
                {
                    if (!lDict.TryGetValue("boundary", out var bndObj) || !(bndObj is IList<object> rawBnd) || rawBnd.Count < 3)
                        continue;
                    double lElevRel = TryGetOptionalDouble(lDict, "elevation") is double le
                        ? RelativeStairElevationFt(b, le, lDict, "boundary", baseZFt, heightFt)
                        : heightFt * 0.5;
                    double lThick = TryGetOptionalDouble(lDict, "thickness") is double lt && lt > 1e-4
                        ? b.Ctx.ToFeet(lt)
                        : waistThicknessFt;
                    double zTop = baseZFt + lElevRel;
                    var loop = BuildOpenOrClosedHorizontalCurveLoop(rawBnd, b.Ctx, zTop - lThick, b.ShortCurveTol, requireClosed: true);
                    var solid = GeometryCreationUtilities.CreateExtrusionGeometry(new List<CurveLoop> { loop }, XYZ.BasisZ, Math.Max(0.05, lThick));
                    if (solid != null && solid.Volume > 1e-9)
                        solids.Add(solid);
                }
            }

            if (solids.Count == 0)
                throw new ArgumentException($"Stair '{syncKey}' requires 'runs' or shorthand 'start' + ('end' or 'angle_deg'/'length').");

            var catId = new ElementId(BuiltInCategory.OST_Stairs);
            if (!DirectShape.IsValidCategoryId(catId, b.Doc))
                catId = new ElementId(BuiltInCategory.OST_GenericModel);

            DirectShape ds;
            string action;
            if (existing?.Element is DirectShape existingDs && existingDs.Category?.Id == catId)
            {
                existingDs.SetShape(solids);
                ds = existingDs;
                action = "updated_in_place";
            }
            else
            {
                bool recreated = false;
                if (existing?.Element != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                    b.Doc.Delete(existing.Element.Id);
                    recreated = true;
                }
                ds = DirectShape.CreateElement(b.Doc, catId);
                ds.ApplicationId = "bimmux";
                ds.ApplicationDataId = syncKey;
                ds.Name = JsonCodec.GetString(el, "name") ?? syncKey;
                ds.SetShape(solids);
                action = recreated ? "recreated" : "created";
            }

            var ifcSpec = ExtractIfcExportSpec(el);
            if (string.IsNullOrWhiteSpace(ifcSpec.ElementClass))
                TrySetBuiltInStringParam(b, ds, BuiltInParameter.IFC_EXPORT_ELEMENT_AS, "default stair ifc", "IfcStair", syncKey);

            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "stair_builder",
                ["severity"] = "warning",
                ["code"] = "STAIR_DIRECTSHAPE_FALLBACK",
                ["sync_key"] = syncKey,
                ["message"] = $"No upper level exists above '{baseLevel.Name}'; created stepped DirectShape stair in OST_Stairs."
            });

            return new BimApplyItemResult { Element = ds, Action = action };
        }

        private static BimApplyItemResult UpsertStair(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var baseLevel = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var topLevel = ResolveTopLevelForStair(b, el, baseLevel, syncKey);

            double baseOffsetFt = b.Ctx.ToFeet(GetDouble(el, "base_offset", 0.0));
            double? explicitTopOffFt = TryGetOptionalDouble(el, "top_offset") is double tov ? (double?)b.Ctx.ToFeet(tov) : null;
            double? explicitHeightFt = TryGetOptionalDouble(el, "height") is double hv && hv > 0.0 ? (double?)b.Ctx.ToFeet(hv) : null;
            double defaultWidthFt = b.Ctx.ToFeet(GetDouble(el, "width", b.Ctx.Units == "m" ? 1.2 : 1200.0));
            double? explicitTreadDepthFt = TryGetOptionalDouble(el, "tread_depth") is double td && td > 0.0 ? (double?)b.Ctx.ToFeet(td) : null;
            double treadDepthFt = explicitTreadDepthFt ?? (280.0 / 304.8);
            double waistThicknessFt = b.Ctx.ToFeet(GetDouble(el, "waist_thickness", b.Ctx.Units == "m" ? 0.15 : 150.0));
            int? explicitRiserCount = TryGetOptionalDouble(el, "riser_count") is double rc && rc >= 1 ? (int?)(int)Math.Round(rc) : null;
            bool autoRailings = JsonCodec.GetBool(el, "auto_railings", false);

            // Single-level model fallback: Revit native StairsEditScope strictly requires topLevel.Elevation > baseLevel.Elevation.
            if (topLevel == null || topLevel.ProjectElevation <= baseLevel.ProjectElevation + 1e-4)
            {
                double fallbackHeightFt = explicitHeightFt ?? (3000.0 / 304.8);
                int fallbackRisers = ComputeDesiredRisers(fallbackHeightFt, explicitRiserCount);
                return BuildSteppedDirectShapeStairFallback(
                    b, el, existing, baseLevel, baseOffsetFt, fallbackHeightFt,
                    defaultWidthFt, treadDepthFt, fallbackRisers, waistThicknessFt, syncKey);
            }

            var (topOffsetFt, effectiveHeightFt) = ComputeStairTopOffsetFt(
                baseLevel.ProjectElevation,
                baseOffsetFt,
                topLevel.ProjectElevation,
                explicitTopOffFt,
                explicitHeightFt);

            if (effectiveHeightFt <= 1e-4)
                throw new ArgumentException($"Stair '{syncKey}' has non-positive effective height between '{baseLevel.Name}' and '{topLevel.Name}'.");

            int desiredRisers = ComputeDesiredRisers(effectiveHeightFt, explicitRiserCount);
            var stairsType = ResolveStairsType(
                b,
                JsonCodec.GetString(el, "type_name"),
                syncKey,
                waistThicknessFt,
                TryGetOptionalDouble(el, "waist_thickness").HasValue,
                effectiveHeightFt / desiredRisers,
                treadDepthFt,
                NarrowestStairRunFt(b, el, defaultWidthFt));
            // Respect StairsType calculation rules (MaxRiserHeight / MinTreadDepth) so Revit does not roll back the run transaction.
            try
            {
                if (stairsType.MaxRiserHeight > 1e-4)
                {
                    int minRisersByType = (int)Math.Ceiling((effectiveHeightFt - 1e-5) / stairsType.MaxRiserHeight);
                    if (minRisersByType > desiredRisers)
                        desiredRisers = minRisersByType;
                }
                if (stairsType.MinTreadDepth > 1e-4 && treadDepthFt < stairsType.MinTreadDepth)
                {
                    treadDepthFt = stairsType.MinTreadDepth;
                    if (explicitTreadDepthFt.HasValue && explicitTreadDepthFt.Value < stairsType.MinTreadDepth)
                        explicitTreadDepthFt = stairsType.MinTreadDepth;
                }
            }
            catch { }
            double stairsBaseZFt = baseLevel.ProjectElevation + baseOffsetFt;

            var baseLevelId = baseLevel.Id;
            var topLevelId = topLevel.Id;
            var stairsTypeId = stairsType.Id;

            bool recreated = false;
            if (existing?.Element != null)
            {
                if (existing.Element is Stairs oldStairs)
                {
                    b.PendingStairSideRailings.Remove(oldStairs.Id.Value);
                    try
                    {
                        var oldRailings = oldStairs.GetAssociatedRailings();
                        if (oldRailings != null)
                        {
                            var untrackedOld = oldRailings
                                .Where(rid => b.Doc.GetElement(rid) is Element re && ElementTracker.TryRead(re) == null)
                                .ToList();
                            if (untrackedOld.Count > 0)
                                b.Doc.Delete(untrackedOld);
                        }
                    }
                    catch { }
                }
                if (b.Doc.GetElement(existing.Element.Id) != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                    b.Doc.Delete(existing.Element.Id);
                }
                recreated = true;
            }

            ElementId createdStairsId = ElementId.InvalidElementId;
            Exception scopeError = null;
            bool needsOutsideGroup = false;

            bool ExecuteStairsScope(bool allowFallbackFlag)
            {
                using (var scope = new StairsEditScope(b.Doc, "bimmux stair"))
                {
                    if (!scope.IsPermitted)
                    {
                        if (allowFallbackFlag)
                        {
                            needsOutsideGroup = true;
                            return false;
                        }
                        throw new InvalidOperationException("StairsEditScope is not permitted in the current Revit document state.");
                    }

                    try
                    {
                        createdStairsId = scope.Start(baseLevelId, topLevelId);

                        using (var stx = new Transaction(b.Doc, "bimmux stair components"))
                        {
                            var txPrep = new BimmuxFailuresPreprocessor(false);
                            var txOpts = stx.GetFailureHandlingOptions();
                            txOpts.SetFailuresPreprocessor(txPrep);
                            txOpts.SetClearAfterRollback(true);
                            stx.SetFailureHandlingOptions(txOpts);

                            stx.Start();

                            var stairs = b.Doc.GetElement(createdStairsId) as Stairs
                                ?? throw new InvalidOperationException("Revit failed to create Stairs element inside StairsEditScope.");

                            if (stairs.GetTypeId() != stairsTypeId)
                                stairs.ChangeTypeId(stairsTypeId);

                            var baseOffParam = stairs.get_Parameter(BuiltInParameter.STAIRS_BASE_OFFSET);
                            if (baseOffParam != null && !baseOffParam.IsReadOnly)
                                baseOffParam.Set(baseOffsetFt);

                            var topOffParam = stairs.get_Parameter(BuiltInParameter.STAIRS_TOP_OFFSET);
                            if (topOffParam != null && !topOffParam.IsReadOnly)
                                topOffParam.Set(topOffsetFt);

                            try { stairs.DesiredRisersNumber = desiredRisers; } catch { }
                            if (explicitTreadDepthFt.HasValue)
                            {
                                try { stairs.ActualTreadDepth = explicitTreadDepthFt.Value; } catch { }
                            }

                            b.Doc.Regenerate();

                            double actualStairsBaseZ = stairs.BaseElevation;
                            double actualTreadDepth = stairs.ActualTreadDepth > 1e-4 ? stairs.ActualTreadDepth : treadDepthFt;
                            double actualRiserH = stairs.ActualRiserHeight > 1e-4 ? stairs.ActualRiserHeight : (effectiveHeightFt / desiredRisers);

                            var createdRuns = new List<StairsRun>();

                            if (el.TryGetValue("runs", out var runsObj) && runsObj is IList<object> runsList && runsList.Count > 0)
                            {
                                double nextRunBaseZ = actualStairsBaseZ;
                                int remainingRisers = desiredRisers;
                                int runIndex = 0;

                                foreach (var rDict in runsList.OfType<Dictionary<string, object>>())
                                {
                                    runIndex++;
                                    var runType = (JsonCodec.GetString(rDict, "type", "straight") ?? "straight").Trim().ToLowerInvariant();
                                    int rCount = TryGetOptionalDouble(rDict, "riser_count") is double rrc && rrc >= 1
                                        ? (int)Math.Round(rrc)
                                        : Math.Max(2, remainingRisers / Math.Max(1, runsList.Count - runIndex + 1));
                                    remainingRisers = Math.Max(2, remainingRisers - rCount);

                                    double? rawBaseElev = TryGetOptionalDouble(rDict, "base_elevation");
                                    double runBaseAbsZ = rawBaseElev.HasValue
                                        ? actualStairsBaseZ + RelativeStairElevationFt(b, rawBaseElev.Value, rDict, runType == "sketched" ? "boundary" : "start", actualStairsBaseZ, effectiveHeightFt)
                                        : nextRunBaseZ;
                                    if (runBaseAbsZ < actualStairsBaseZ)
                                        runBaseAbsZ = actualStairsBaseZ;

                                    if (runType == "sketched")
                                    {
                                        double relElev = Math.Max(0.0, runBaseAbsZ - actualStairsBaseZ);
                                        var bndCurves = BuildFlattenedLineOrArcCurves(
                                            rDict.TryGetValue("boundary", out var rbObj) ? rbObj as IList<object> : null,
                                            b.Ctx, runBaseAbsZ, b.ShortCurveTol);
                                        var riserCurves = BuildFlattenedLineOrArcCurves(
                                            rDict.TryGetValue("risers", out var rrObj) ? rrObj as IList<object> : null,
                                            b.Ctx, runBaseAbsZ, b.ShortCurveTol);
                                        var pathCurves = BuildFlattenedLineOrArcCurves(
                                            rDict.TryGetValue("path", out var rpObj) ? rpObj as IList<object> : null,
                                            b.Ctx, runBaseAbsZ, b.ShortCurveTol);

                                        var sketchedRun = StairsRun.CreateSketchedRun(
                                            b.Doc, createdStairsId, relElev, bndCurves, riserCurves, pathCurves);
                                        createdRuns.Add(sketchedRun);
                                        nextRunBaseZ = actualStairsBaseZ + sketchedRun.TopElevation;
                                    }
                                    else
                                    {
                                        if (!TryReadPointFt(b.Ctx, rDict.TryGetValue("start", out var sObj) ? sObj : null, runBaseAbsZ, out var startPt))
                                            throw new ArgumentException($"Straight stair run #{runIndex} requires 'start'.");

                                        XYZ endPt = null;
                                        if (rDict.TryGetValue("end", out var eObj))
                                            TryReadPointFt(b.Ctx, eObj, runBaseAbsZ, out endPt);

                                        double? ang = TryGetOptionalDouble(rDict, "angle_deg") ?? TryGetOptionalDouble(rDict, "angle");
                                        if (ang.HasValue) ang = ang.Value + b.Ctx.RotationRad * 180.0 / Math.PI;
                                        double? lenFt = TryGetOptionalDouble(rDict, "length") is double lv ? (double?)b.Ctx.ToFeet(lv) : null;
                                        double? wFt = TryGetOptionalDouble(rDict, "width") is double wv ? (double?)b.Ctx.ToFeet(wv) : null;

                                        var geom = ComputeStairRunGeometry(
                                            (startPt.X, startPt.Y, startPt.Z),
                                            endPt != null ? ((double, double, double)?)(endPt.X, endPt.Y, endPt.Z) : null,
                                            ang,
                                            lenFt,
                                            wFt,
                                            defaultWidthFt,
                                            actualTreadDepth,
                                            rCount,
                                            runBaseAbsZ);

                                        var runLine = Line.CreateBound(
                                            new XYZ(geom.StartFt.X, geom.StartFt.Y, geom.StartFt.Z),
                                            new XYZ(geom.EndFt.X, geom.EndFt.Y, geom.EndFt.Z));
                                        var just = ParseStairsRunJustification(JsonCodec.GetString(rDict, "justification", "center"));
                                        var straightRun = StairsRun.CreateStraightRun(b.Doc, createdStairsId, runLine, just);
                                        try { straightRun.ActualRunWidth = geom.WidthFt; } catch { }
                                        createdRuns.Add(straightRun);
                                        nextRunBaseZ = actualStairsBaseZ + straightRun.TopElevation;
                                    }
                                }
                            }
                            else
                            {
                                // Shorthand single straight run: start + (end OR angle_deg/angle + length) + width
                                if (!TryReadPointFt(b.Ctx, el.TryGetValue("start", out var shStart) ? shStart : null, actualStairsBaseZ, out var startPt))
                                    throw new ArgumentException($"Stair '{syncKey}' requires 'runs' or shorthand 'start'.");

                                XYZ endPt = null;
                                if (el.TryGetValue("end", out var shEnd))
                                    TryReadPointFt(b.Ctx, shEnd, actualStairsBaseZ, out endPt);

                                double? ang = TryGetOptionalDouble(el, "angle_deg") ?? TryGetOptionalDouble(el, "angle");
                                if (ang.HasValue) ang = ang.Value + b.Ctx.RotationRad * 180.0 / Math.PI;
                                double? lenFt = TryGetOptionalDouble(el, "length") is double lv ? (double?)b.Ctx.ToFeet(lv) : null;

                                var geom = ComputeStairRunGeometry(
                                    (startPt.X, startPt.Y, startPt.Z),
                                    endPt != null ? ((double, double, double)?)(endPt.X, endPt.Y, endPt.Z) : null,
                                    ang,
                                    lenFt,
                                    defaultWidthFt,
                                    defaultWidthFt,
                                    actualTreadDepth,
                                    desiredRisers,
                                    actualStairsBaseZ);

                                var runLine = Line.CreateBound(
                                    new XYZ(geom.StartFt.X, geom.StartFt.Y, geom.StartFt.Z),
                                    new XYZ(geom.EndFt.X, geom.EndFt.Y, geom.EndFt.Z));
                                var just = ParseStairsRunJustification(JsonCodec.GetString(el, "justification", "center"));
                                var straightRun = StairsRun.CreateStraightRun(b.Doc, createdStairsId, runLine, just);
                                try { straightRun.ActualRunWidth = geom.WidthFt; } catch { }
                                createdRuns.Add(straightRun);
                            }

                            // Landings
                            bool hasExplicitLandingsKey = el.TryGetValue("landings", out var landObj) && landObj is IList<object>;
                            if (hasExplicitLandingsKey && landObj is IList<object> landingsList)
                            {
                                foreach (var lDict in landingsList.OfType<Dictionary<string, object>>())
                                {
                                    if (!lDict.TryGetValue("boundary", out var bndObj) || !(bndObj is IList<object> rawBnd) || rawBnd.Count < 3)
                                        continue;

                                    double relElev = TryGetOptionalDouble(lDict, "elevation") is double le
                                        ? RelativeStairElevationFt(b, le, lDict, "boundary", actualStairsBaseZ, effectiveHeightFt)
                                        : (createdRuns.Count > 0 ? Math.Max(actualRiserH, createdRuns[0].TopElevation) : effectiveHeightFt * 0.5);
                                    double minLandingElev = Math.Max(0.05, actualRiserH * 0.5 + 1e-4);
                                    if (relElev < minLandingElev)
                                        relElev = minLandingElev;

                                    var landingLoop = BuildOpenOrClosedHorizontalCurveLoop(
                                        rawBnd, b.Ctx, actualStairsBaseZ + relElev, b.ShortCurveTol, requireClosed: true);
                                    StairsLanding.CreateSketchedLanding(b.Doc, createdStairsId, landingLoop, relElev);
                                }
                            }
                            else if (!hasExplicitLandingsKey && createdRuns.Count >= 2)
                            {
                                for (int i = 0; i < createdRuns.Count - 1; i++)
                                {
                                    try
                                    {
                                        StairsLanding.CreateAutomaticLanding(b.Doc, createdRuns[i].Id, createdRuns[i + 1].Id);
                                    }
                                    catch (Exception ex)
                                    {
                                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                        {
                                            ["source"] = "stair_builder",
                                            ["severity"] = "warning",
                                            ["sync_key"] = syncKey,
                                            ["message"] = $"Automatic landing between runs {i} and {i + 1} could not be created: {ex.Message}"
                                        });
                                    }
                                }
                            }

                            var txStatus = stx.Commit();
                            if (txPrep.CapturedWarnings.Count > 0)
                                b.Warnings.AddRange(txPrep.CapturedWarnings);
                            if (txStatus != TransactionStatus.Committed)
                            {
                                var errDetails = txPrep.CapturedErrors.Count > 0
                                    ? " Errors: " + string.Join("; ", txPrep.CapturedErrors.Select(e => e.TryGetValue("message", out var m) ? m?.ToString() : ""))
                                    : string.Empty;
                                throw new InvalidOperationException($"Inner stair transaction finished with status '{txStatus}'.{errDetails}");
                            }
                        }

                        var commitPrep = new BimmuxFailuresPreprocessor(false);
                        scope.Commit(commitPrep);
                        if (commitPrep.CapturedWarnings.Count > 0)
                            b.Warnings.AddRange(commitPrep.CapturedWarnings);
                        if (scope.IsActive)
                        {
                            scope.Cancel();
                            throw new InvalidOperationException("StairsEditScope remained active after Commit.");
                        }

                        return true;
                    }
                    catch (Exception ex)
                    {
                        scopeError = ex;
                        try
                        {
                            if (scope.IsActive)
                                scope.Cancel();
                        }
                        catch { }
                        return false;
                    }
                }
            }

            bool ok;
            if (b.TxContext != null)
            {
                ok = b.TxContext.RunOutsideTransaction(() => ExecuteStairsScope(allowFallbackFlag: true));
                if (!ok && needsOutsideGroup)
                {
                    scopeError = null;
                    ok = b.TxContext.RunOutsideTransactionGroup(() => ExecuteStairsScope(allowFallbackFlag: false));
                }
            }
            else
            {
                ok = ExecuteStairsScope(allowFallbackFlag: false);
            }

            if (!ok || createdStairsId == null || createdStairsId == ElementId.InvalidElementId)
            {
                throw scopeError ?? new InvalidOperationException($"Failed creating native Revit Stairs '{syncKey}'.");
            }

            // Back inside the resumed active Transaction: re-fetch stairs and clean up auto-spawned railings
            var createdStairs = b.Doc.GetElement(createdStairsId) as Stairs
                ?? throw new InvalidOperationException($"Stairs element {createdStairsId.Value} not found after StairsEditScope commit.");

            if (!autoRailings)
            {
                b.Doc.Regenerate();
                try
                {
                    var assocIds = createdStairs.GetAssociatedRailings();
                    if (assocIds != null && assocIds.Count > 0)
                    {
                        var toRemove = new List<ElementId>();
                        foreach (var rid in assocIds)
                        {
                            var rEl = b.Doc.GetElement(rid);
                            if (rEl != null && rEl.IsValidObject && ElementTracker.TryRead(rEl) == null)
                                toRemove.Add(rid);
                        }
                        if (toRemove.Count > 0)
                            b.Doc.Delete(toRemove);
                    }
                }
                catch (Exception ex)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "stair_builder",
                        ["severity"] = "warning",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Failed removing auto-spawned stair railings: {ex.Message}"
                    });
                }
            }

            return new BimApplyItemResult { Element = createdStairs, Action = recreated ? "recreated" : "created" };
        }

        private static void ApplyRampDefaultIfcExport(
            BimBuildContext b,
            Element elem,
            Dictionary<string, object> el,
            string syncKey)
        {
            if (elem == null) return;
            var spec = ExtractIfcExportSpec(el);
            if (string.IsNullOrWhiteSpace(spec.ElementClass))
                TrySetBuiltInStringParam(b, elem, BuiltInParameter.IFC_EXPORT_ELEMENT_AS, "default ramp ifc", "IfcRamp", syncKey);
            if (string.IsNullOrWhiteSpace(spec.PredefinedType))
                TrySetBuiltInStringParam(b, elem, BuiltInParameter.IFC_EXPORT_PREDEFINEDTYPE, "default ramp ifc predefined_type", "STRAIGHT_RUN_RAMP", syncKey);
        }

        /// <summary>
        /// Vertical cut height (along Z) of a ramp slab whose perpendicular thickness is
        /// <paramref name="thicknessFt"/> over horizontal length <paramref name="horizLenFt"/> and
        /// vertical rise <paramref name="riseFt"/>. Matches <c>build_straight_ramp_run_mesh</c> in
        /// <c>crates/bimmux-geom</c> (<c>thickness / cos(pitch)</c>, clamped for steep pitches).
        /// </summary>
        internal static double ComputeVerticalRampThicknessFt(double thicknessFt, double horizLenFt, double riseFt)
        {
            double thick = Math.Max(0.0, thicknessFt);
            if (thick <= 0.0 || horizLenFt <= 1e-6)
                return thick;
            double slopeLen = Math.Sqrt(horizLenFt * horizLenFt + riseFt * riseFt);
            double cosPitch = slopeLen > 1e-9 ? horizLenFt / slopeLen : 1.0;
            return Math.Min(thick / Math.Max(cosPitch, 0.35), thick * 2.5);
        }

        private static Solid BuildSlopedPrismSolid(
            XYZ startTop,
            XYZ endTop,
            double widthFt,
            double thicknessFt)
        {
            var dx = endTop.X - startTop.X;
            var dy = endTop.Y - startTop.Y;
            double horizLen = Math.Sqrt(dx * dx + dy * dy);
            if (horizLen < 1e-5)
                throw new ArgumentException("Ramp run has zero horizontal length.");

            var dirXy = new XYZ(dx / horizLen, dy / horizLen, 0.0);
            var right = new XYZ(dirXy.Y, -dirXy.X, 0.0);
            double halfW = Math.Max(0.05, widthFt) * 0.5;
            double thick = Math.Max(0.05, ComputeVerticalRampThicknessFt(thicknessFt, horizLen, endTop.Z - startTop.Z));

            var offsetLeft = right.Multiply(-halfW);
            var a = startTop + offsetLeft;
            var bPt = endTop + offsetLeft;
            var c = new XYZ(bPt.X, bPt.Y, bPt.Z - thick);
            var d = new XYZ(a.X, a.Y, a.Z - thick);

            var profile = new CurveLoop();
            profile.Append(Line.CreateBound(a, bPt));
            profile.Append(Line.CreateBound(bPt, c));
            profile.Append(Line.CreateBound(c, d));
            profile.Append(Line.CreateBound(d, a));

            return GeometryCreationUtilities.CreateExtrusionGeometry(
                new List<CurveLoop> { profile },
                right,
                Math.Max(0.05, widthFt));
        }

        private static IList<GeometryObject> BuildCurvedRampSolids(
            Curve centerline,
            double startZFt,
            double endZFt,
            double widthFt,
            double thicknessFt,
            ElementId materialId)
        {
            var pts = centerline.Tessellate();
            if (pts == null || pts.Count < 2)
                throw new ArgumentException("Curved ramp centerline produced fewer than 2 tessellation points.");

            var flatPts = new List<XYZ>(pts.Count);
            double totalLen = 0.0;
            var cumLens = new List<double>(pts.Count) { 0.0 };
            for (int i = 0; i < pts.Count; i++)
            {
                var p = new XYZ(pts[i].X, pts[i].Y, 0.0);
                flatPts.Add(p);
                if (i > 0)
                {
                    totalLen += p.DistanceTo(flatPts[i - 1]);
                    cumLens.Add(totalLen);
                }
            }
            if (totalLen < 1e-5)
                throw new ArgumentException("Curved ramp centerline has zero length.");

            double halfW = Math.Max(0.05, widthFt) * 0.5;
            double thick = Math.Max(0.05, ComputeVerticalRampThicknessFt(thicknessFt, totalLen, endZFt - startZFt));
            var matId = materialId ?? ElementId.InvalidElementId;

            var topL = new List<XYZ>(flatPts.Count);
            var topR = new List<XYZ>(flatPts.Count);
            var botL = new List<XYZ>(flatPts.Count);
            var botR = new List<XYZ>(flatPts.Count);

            for (int i = 0; i < flatPts.Count; i++)
            {
                XYZ tangent;
                if (i == 0) tangent = (flatPts[1] - flatPts[0]).Normalize();
                else if (i == flatPts.Count - 1) tangent = (flatPts[i] - flatPts[i - 1]).Normalize();
                else tangent = (flatPts[i + 1] - flatPts[i - 1]).Normalize();

                var right = new XYZ(tangent.Y, -tangent.X, 0.0);
                double t = cumLens[i] / totalLen;
                double zTop = startZFt + t * (endZFt - startZFt);
                double zBot = zTop - thick;
                var center = flatPts[i];

                topL.Add(new XYZ(center.X - right.X * halfW, center.Y - right.Y * halfW, zTop));
                topR.Add(new XYZ(center.X + right.X * halfW, center.Y + right.Y * halfW, zTop));
                botL.Add(new XYZ(center.X - right.X * halfW, center.Y - right.Y * halfW, zBot));
                botR.Add(new XYZ(center.X + right.X * halfW, center.Y + right.Y * halfW, zBot));
            }

            var builder = new TessellatedShapeBuilder();
            builder.OpenConnectedFaceSet(true);

            void AddQuad(XYZ p0, XYZ p1, XYZ p2, XYZ p3)
            {
                builder.AddFace(new TessellatedFace(new List<XYZ> { p0, p1, p2 }, matId));
                builder.AddFace(new TessellatedFace(new List<XYZ> { p0, p2, p3 }, matId));
            }

            int last = flatPts.Count - 1;
            for (int i = 0; i < last; i++)
            {
                // Top face
                AddQuad(topL[i], topR[i], topR[i + 1], topL[i + 1]);
                // Bottom face
                AddQuad(botR[i], botL[i], botL[i + 1], botR[i + 1]);
                // Left side
                AddQuad(botL[i], topL[i], topL[i + 1], botL[i + 1]);
                // Right side
                AddQuad(topR[i], botR[i], botR[i + 1], topR[i + 1]);
            }
            // Start cap and End cap
            AddQuad(botL[0], botR[0], topR[0], topL[0]);
            AddQuad(botR[last], botL[last], topL[last], topR[last]);

            builder.CloseConnectedFaceSet();
            builder.Target = TessellatedShapeBuilderTarget.Solid;
            builder.Fallback = TessellatedShapeBuilderFallback.Mesh;
            builder.Build();
            return builder.GetBuildResult().GetGeometricalObjects();
        }

        private static BimApplyItemResult UpsertRampDirectShape(
            BimBuildContext b,
            Dictionary<string, object> el,
            TrackRecord existing,
            Level baseLevel,
            double? topElevFt,
            double baseOffsetFt,
            double defaultWidthFt,
            double thicknessFt,
            double? explicitHeightFt,
            double? explicitSlopeTan,
            string syncKey)
        {
            double baseZFt = baseLevel.ProjectElevation + baseOffsetFt;
            double totalHeightFt = explicitHeightFt
                ?? (topElevFt.HasValue ? (topElevFt.Value - baseZFt) : 0.0);

            var geoms = new List<GeometryObject>();
            var matId = ResolveMaterialId(b, JsonCodec.GetString(el, "material"), syncKey);
            var storedRuns = new List<object>();
            var storedLandings = new List<object>();
            Dictionary<string, object> storedTopCurve = null;
            List<object> storedTopStart = null;
            List<object> storedTopEnd = null;
            List<object> storedTopBoundary = null;
            double minBuiltZ = double.PositiveInfinity;
            double maxBuiltZ = double.NegativeInfinity;
            bool usedWidth = TryGetOptionalDouble(el, "width").HasValue;

            if (el.TryGetValue("runs", out var runsObj) && runsObj is IList<object> runsList && runsList.Count > 0)
            {
                double curZ = baseZFt;
                int remainingRuns = runsList.Count;
                foreach (var rDict in runsList.OfType<Dictionary<string, object>>())
                {
                    double rWidth = TryGetOptionalDouble(rDict, "width") is double rw && rw > 1e-4
                        ? b.Ctx.ToFeet(rw)
                        : defaultWidthFt;
                    double? explicitRunThickFt = TryGetOptionalDouble(rDict, "thickness") is double rt && rt > 1e-4
                        ? (double?)b.Ctx.ToFeet(rt)
                        : null;
                    double rThick = explicitRunThickFt ?? thicknessFt;
                    double? rBaseElev = TryGetOptionalDouble(rDict, "base_elevation");
                    double runStartZ = rBaseElev.HasValue
                        ? baseZFt + RelativeStairElevationFt(
                            b, rBaseElev.Value, rDict,
                            rDict.ContainsKey("curve") ? "curve" : "start",
                            baseZFt, totalHeightFt)
                        : curZ;
                    double? rHeight = TryGetOptionalDouble(rDict, "height") is double rh ? (double?)b.Ctx.ToFeet(rh) : null;
                    double? rSlope = TryGetOptionalDouble(rDict, "slope");

                    if (rDict.TryGetValue("curve", out var rcObj) && rcObj is Dictionary<string, object> rcDict)
                    {
                        var c = GeometryConverter.ToRevitCurve(rcDict, b.Ctx, b.ShortCurveTol);
                        double runLen = c.Length;
                        double rise = rHeight
                            ?? (rSlope.HasValue ? rSlope.Value * runLen : (totalHeightFt > 1e-4 ? (baseZFt + totalHeightFt - runStartZ) / Math.Max(1, remainingRuns) : runLen * (explicitSlopeTan ?? (1.0 / 12.0))));
                        double runEndZ = runStartZ + rise;

                        if (c is Line ln)
                        {
                            var sTop = new XYZ(ln.GetEndPoint(0).X, ln.GetEndPoint(0).Y, runStartZ);
                            var eTop = new XYZ(ln.GetEndPoint(1).X, ln.GetEndPoint(1).Y, runEndZ);
                            geoms.Add(BuildSlopedPrismSolid(sTop, eTop, rWidth, rThick));
                        }
                        else
                        {
                            foreach (var g in BuildCurvedRampSolids(c, runStartZ, runEndZ, rWidth, rThick, matId))
                                geoms.Add(g);
                        }

                        var sr = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["type"] = JsonCodec.GetString(rDict, "type") ?? (c is Line ? "straight" : "arc"),
                            ["width_ft"] = rWidth,
                            ["base_elevation_ft"] = runStartZ,
                            ["curve"] = SerializeRevitCurveFt(c, runStartZ, runEndZ),
                            ["start_ft"] = PointFtToList(c.GetEndPoint(0).X, c.GetEndPoint(0).Y, runStartZ),
                            ["end_ft"] = PointFtToList(c.GetEndPoint(1).X, c.GetEndPoint(1).Y, runEndZ)
                        };
                        if (explicitRunThickFt.HasValue) sr["thickness_ft"] = explicitRunThickFt.Value;
                        if (Math.Abs(rise) > 1e-6) sr["height_ft"] = rise;
                        if (rSlope.HasValue && rSlope.Value > 1e-6) sr["slope"] = rSlope.Value;
                        storedRuns.Add(sr);
                        usedWidth = true;
                        minBuiltZ = Math.Min(minBuiltZ, Math.Min(runStartZ, runEndZ));
                        maxBuiltZ = Math.Max(maxBuiltZ, Math.Max(runStartZ, runEndZ));
                        curZ = runEndZ;
                    }
                    else if (TryReadPointFt(b.Ctx, rDict.TryGetValue("start", out var sObj) ? sObj : null, runStartZ, out var sPt) &&
                             TryReadPointFt(b.Ctx, rDict.TryGetValue("end", out var eObj) ? eObj : null, runStartZ, out var ePt))
                    {
                        double runLen = Math.Sqrt(Math.Pow(ePt.X - sPt.X, 2) + Math.Pow(ePt.Y - sPt.Y, 2));
                        double rise = rHeight
                            ?? (rSlope.HasValue ? rSlope.Value * runLen : (Math.Abs(ePt.Z - sPt.Z) > 1e-4 ? (ePt.Z - sPt.Z) : (totalHeightFt > 1e-4 ? (baseZFt + totalHeightFt - runStartZ) / Math.Max(1, remainingRuns) : runLen * (explicitSlopeTan ?? (1.0 / 12.0)))));
                        double runEndZ = runStartZ + rise;
                        geoms.Add(BuildSlopedPrismSolid(
                            new XYZ(sPt.X, sPt.Y, runStartZ),
                            new XYZ(ePt.X, ePt.Y, runEndZ),
                            rWidth,
                            rThick));

                        var sr = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["type"] = JsonCodec.GetString(rDict, "type") ?? "straight",
                            ["width_ft"] = rWidth,
                            ["base_elevation_ft"] = runStartZ,
                            ["start_ft"] = PointFtToList(sPt.X, sPt.Y, runStartZ),
                            ["end_ft"] = PointFtToList(ePt.X, ePt.Y, runEndZ)
                        };
                        if (explicitRunThickFt.HasValue) sr["thickness_ft"] = explicitRunThickFt.Value;
                        if (Math.Abs(rise) > 1e-6) sr["height_ft"] = rise;
                        if (rSlope.HasValue && rSlope.Value > 1e-6) sr["slope"] = rSlope.Value;
                        storedRuns.Add(sr);
                        usedWidth = true;
                        minBuiltZ = Math.Min(minBuiltZ, Math.Min(runStartZ, runEndZ));
                        maxBuiltZ = Math.Max(maxBuiltZ, Math.Max(runStartZ, runEndZ));
                        curZ = runEndZ;
                    }
                    remainingRuns--;
                }
            }
            else if (el.TryGetValue("curve", out var curveObj) && curveObj is Dictionary<string, object> curveDict)
            {
                var c = GeometryConverter.ToRevitCurve(curveDict, b.Ctx, b.ShortCurveTol);
                double runLen = c.Length;
                double rise = explicitHeightFt
                    ?? (topElevFt.HasValue ? (topElevFt.Value - baseZFt) : (explicitSlopeTan.HasValue ? explicitSlopeTan.Value * runLen : (Math.Abs(c.GetEndPoint(1).Z - c.GetEndPoint(0).Z) > 1e-4 ? (c.GetEndPoint(1).Z - c.GetEndPoint(0).Z) : runLen / 12.0)));
                double endZ = baseZFt + rise;

                if (c is Line ln)
                {
                    geoms.Add(BuildSlopedPrismSolid(
                        new XYZ(ln.GetEndPoint(0).X, ln.GetEndPoint(0).Y, baseZFt),
                        new XYZ(ln.GetEndPoint(1).X, ln.GetEndPoint(1).Y, endZ),
                        defaultWidthFt,
                        thicknessFt));
                }
                else
                {
                    foreach (var g in BuildCurvedRampSolids(c, baseZFt, endZ, defaultWidthFt, thicknessFt, matId))
                        geoms.Add(g);
                }

                storedTopCurve = SerializeRevitCurveFt(c, baseZFt, endZ);
                storedTopStart = PointFtToList(c.GetEndPoint(0).X, c.GetEndPoint(0).Y, baseZFt);
                storedTopEnd = PointFtToList(c.GetEndPoint(1).X, c.GetEndPoint(1).Y, endZ);
                usedWidth = true;
                minBuiltZ = Math.Min(minBuiltZ, Math.Min(baseZFt, endZ));
                maxBuiltZ = Math.Max(maxBuiltZ, Math.Max(baseZFt, endZ));
            }
            else if (el.TryGetValue("boundary", out var bndObj) && bndObj is IList<object> rawBnd && rawBnd.Count >= 3)
            {
                var loop = BuildOpenOrClosedHorizontalCurveLoop(rawBnd, b.Ctx, baseZFt - thicknessFt, b.ShortCurveTol, requireClosed: true);
                var solid = GeometryCreationUtilities.CreateExtrusionGeometry(new List<CurveLoop> { loop }, XYZ.BasisZ, Math.Max(0.05, thicknessFt));
                if (solid != null && solid.Volume > 1e-9)
                    geoms.Add(solid);
                storedTopBoundary = new List<object>();
                foreach (Curve bc in loop)
                    storedTopBoundary.Add(SerializeRevitCurveFt(bc, baseZFt, baseZFt));
            }

            if (el.TryGetValue("landings", out var landObj) && landObj is IList<object> landingsList)
            {
                foreach (var lDict in landingsList.OfType<Dictionary<string, object>>())
                {
                    if (!lDict.TryGetValue("boundary", out var lBndObj) || !(lBndObj is IList<object> rawLBnd) || rawLBnd.Count < 3)
                        continue;
                    double lElev = TryGetOptionalDouble(lDict, "elevation") is double le
                        ? baseZFt + RelativeStairElevationFt(b, le, lDict, "boundary", baseZFt, totalHeightFt)
                        : baseZFt + (totalHeightFt > 1e-4 ? totalHeightFt * 0.5 : 0.0);
                    double lThick = TryGetOptionalDouble(lDict, "thickness") is double lt && lt > 1e-4
                        ? b.Ctx.ToFeet(lt)
                        : thicknessFt;
                    var loop = BuildOpenOrClosedHorizontalCurveLoop(rawLBnd, b.Ctx, lElev - lThick, b.ShortCurveTol, requireClosed: true);
                    var solid = GeometryCreationUtilities.CreateExtrusionGeometry(new List<CurveLoop> { loop }, XYZ.BasisZ, Math.Max(0.05, lThick));
                    if (solid != null && solid.Volume > 1e-9)
                        geoms.Add(solid);

                    var lCurves = new List<object>();
                    foreach (Curve lc in loop)
                        lCurves.Add(SerializeRevitCurveFt(lc, lElev, lElev));
                    storedLandings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["elevation_ft"] = lElev,
                        ["thickness_ft"] = lThick,
                        ["boundary"] = lCurves
                    });
                }
            }

            if (geoms.Count == 0)
                throw new ArgumentException($"Ramp '{syncKey}' produced no geometry. Supply 'curve', 'boundary', or 'runs'.");

            var catId = new ElementId(BuiltInCategory.OST_Ramps);
            if (!DirectShape.IsValidCategoryId(catId, b.Doc))
                catId = new ElementId(BuiltInCategory.OST_GenericModel);

            DirectShape ds;
            string action;
            if (existing?.Element is DirectShape existingDs && existingDs.Category?.Id == catId)
            {
                existingDs.SetShape(geoms);
                ds = existingDs;
                action = "updated_in_place";
            }
            else
            {
                bool recreated = false;
                if (existing?.Element != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                    b.Doc.Delete(existing.Element.Id);
                    recreated = true;
                }
                ds = DirectShape.CreateElement(b.Doc, catId);
                ds.ApplicationId = "bimmux";
                ds.ApplicationDataId = syncKey;
                ds.Name = JsonCodec.GetString(el, "name") ?? syncKey;
                ds.SetShape(geoms);
                action = recreated ? "recreated" : "created";
            }

            ApplyRampDefaultIfcExport(b, ds, el, syncKey);

            // Persist DirectShape ramp geometry metadata in its own ExtensibleStorage schema so pull returns
            // runs, landings, width, thickness and height without breaking old models.
            var rampSpec = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["v"] = 1,
                ["level"] = baseLevel.Name ?? string.Empty,
                ["base_offset_ft"] = baseOffsetFt,
                ["thickness_ft"] = thicknessFt
            };
            string topLvlName = JsonCodec.GetString(el, "top_level");
            if (!string.IsNullOrWhiteSpace(topLvlName))
            {
                rampSpec["top_level"] = topLvlName;
                if (TryGetOptionalDouble(el, "top_offset") is double rawTo)
                    rampSpec["top_offset_ft"] = b.Ctx.ToFeet(rawTo);
            }
            string reqTypeName = JsonCodec.GetString(el, "type_name");
            if (!string.IsNullOrWhiteSpace(reqTypeName))
                rampSpec["type_name"] = reqTypeName;
            string reqMatName = JsonCodec.GetString(el, "material");
            if (!string.IsNullOrWhiteSpace(reqMatName))
                rampSpec["material"] = reqMatName;
            if (usedWidth && defaultWidthFt > 1e-6)
                rampSpec["width_ft"] = defaultWidthFt;
            double effectiveHeightFt = totalHeightFt > 1e-6
                ? totalHeightFt
                : (maxBuiltZ > minBuiltZ + 1e-6 ? maxBuiltZ - minBuiltZ : 0.0);
            if (effectiveHeightFt > 1e-6)
                rampSpec["height_ft"] = effectiveHeightFt;
            if (explicitSlopeTan.HasValue && explicitSlopeTan.Value > 1e-6)
                rampSpec["slope"] = explicitSlopeTan.Value;
            if (JsonCodec.GetBool(el, "solid", false))
                rampSpec["solid"] = true;
            if (storedRuns.Count > 0)
                rampSpec["runs"] = storedRuns;
            if (storedLandings.Count > 0)
                rampSpec["landings"] = storedLandings;
            if (storedTopCurve != null)
                rampSpec["curve"] = storedTopCurve;
            if (storedTopStart != null)
                rampSpec["start_ft"] = storedTopStart;
            if (storedTopEnd != null)
                rampSpec["end_ft"] = storedTopEnd;
            if (storedTopBoundary != null && storedTopBoundary.Count >= 3)
                rampSpec["boundary"] = storedTopBoundary;
            if (TryComputeGeometryBoundsFt(ds, geoms, out var bMinFt, out var bMaxFt))
            {
                rampSpec["bbox_min_ft"] = PointFtToList(bMinFt.X, bMinFt.Y, bMinFt.Z);
                rampSpec["bbox_max_ft"] = PointFtToList(bMaxFt.X, bMaxFt.Y, bMaxFt.Z);
            }
            ElementTracker.WriteRampSpec(ds, JsonCodec.Serialize(rampSpec));

            return new BimApplyItemResult { Element = ds, Action = action };
        }

        private static BimApplyItemResult UpsertRamp(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var topLevelName = JsonCodec.GetString(el, "top_level");
            Level topLevel = !string.IsNullOrWhiteSpace(topLevelName) ? ResolveLevel(b, topLevelName, syncKey) : null;

            double? topElevFt = topLevel?.ProjectElevation + b.Ctx.ToFeet(GetDouble(el, "top_offset", 0.0));
            double baseOffsetFt = b.Ctx.ToFeet(GetDouble(el, "base_offset", 0.0));
            double defaultWidthFt = b.Ctx.ToFeet(GetDouble(el, "width", b.Ctx.Units == "m" ? 1.5 : 1500.0));
            double? rawThickness = TryGetOptionalDouble(el, "thickness");
            bool thicknessIsKnown = rawThickness.HasValue && rawThickness.Value > 1e-6;
            double thicknessFt = thicknessIsKnown
                ? b.Ctx.ToFeet(rawThickness.Value)
                : b.Ctx.ToFeet(b.Ctx.Units == "m" ? 0.2 : 200.0);
            double? explicitHeightFt = TryGetOptionalDouble(el, "height") is double hv ? (double?)b.Ctx.ToFeet(hv) : null;
            double? explicitSlopeTan = TryGetOptionalDouble(el, "slope");

            string rep = SelectRampRepresentation(el);
            if (rep == "direct_shape")
            {
                return UpsertRampDirectShape(
                    b, el, existing, level, topElevFt, baseOffsetFt, defaultWidthFt, thicknessFt,
                    explicitHeightFt, explicitSlopeTan, syncKey);
            }

            // Single-flight straight sloped_floor representation using Revit Floor.Create(..., slopeArrow, slopeTan)
            // Extract optional single run fallback if 'curve' and 'boundary' are omitted but 'runs' has 1 item
            Dictionary<string, object> geomSource = el;
            if (!el.ContainsKey("curve") && !el.ContainsKey("boundary") &&
                el.TryGetValue("runs", out var singleRunsObj) && singleRunsObj is IList<object> singleRuns && singleRuns.Count == 1 &&
                singleRuns[0] is Dictionary<string, object> firstRun)
            {
                geomSource = firstRun;
                if (TryGetOptionalDouble(firstRun, "width") is double rw && rw > 1e-4)
                    defaultWidthFt = b.Ctx.ToFeet(rw);
                if (!thicknessIsKnown && TryGetOptionalDouble(firstRun, "thickness") is double rth && rth > 1e-6)
                {
                    thicknessFt = b.Ctx.ToFeet(rth);
                    thicknessIsKnown = true;
                }
                if (!explicitHeightFt.HasValue && TryGetOptionalDouble(firstRun, "height") is double rh)
                    explicitHeightFt = b.Ctx.ToFeet(rh);
                if (!explicitSlopeTan.HasValue && TryGetOptionalDouble(firstRun, "slope") is double rs)
                    explicitSlopeTan = rs;
            }

            // FloorType CompoundStructure thickness is measured perpendicular to the sloped surface,
            // matching build_ramp_mesh in bimmux-geom (vertical cut = thickness / cos(pitch)).
            var floorType = ResolveRampFloorType(b, el, JsonCodec.GetString(el, "type_name"), thicknessFt, thicknessIsKnown, syncKey);

            (double X, double Y, double Z)? curveStartFt = null;
            (double X, double Y, double Z)? curveEndFt = null;
            if (geomSource.TryGetValue("curve", out var cObj) && cObj is Dictionary<string, object> cDict)
            {
                var c = GeometryConverter.ToRevitCurve(cDict, b.Ctx, b.ShortCurveTol);
                var p0 = c.GetEndPoint(0);
                var p1 = c.GetEndPoint(1);
                curveStartFt = (p0.X, p0.Y, p0.Z);
                curveEndFt = (p1.X, p1.Y, p1.Z);
            }
            else if (TryReadPointFt(b.Ctx, geomSource.TryGetValue("start", out var rsObj) ? rsObj : null, level.ProjectElevation, out var sPt) &&
                     TryReadPointFt(b.Ctx, geomSource.TryGetValue("end", out var reObj) ? reObj : null, level.ProjectElevation, out var ePt))
            {
                curveStartFt = (sPt.X, sPt.Y, sPt.Z);
                curveEndFt = (ePt.X, ePt.Y, ePt.Z);
            }

            ((double X, double Y) Tail, (double X, double Y) Head)? explicitArrow = null;
            if (el.TryGetValue("slope_arrow", out var saObj) && saObj is Dictionary<string, object> saDict)
            {
                if (TryReadPointFt(b.Ctx, saDict.TryGetValue("start", out var sat) ? sat : null, level.ProjectElevation, out var tPt) &&
                    TryReadPointFt(b.Ctx, saDict.TryGetValue("end", out var sah) ? sah : null, level.ProjectElevation, out var hPt))
                {
                    explicitArrow = ((tPt.X, tPt.Y), (hPt.X, hPt.Y));
                }
            }

            CurveLoop profileLoop;
            List<(double X, double Y)> explicitVerts = null;
            if (geomSource.TryGetValue("boundary", out var bndObj) && bndObj is IList<object> rawBoundary && rawBoundary.Count >= 3)
            {
                profileLoop = BuildOpenOrClosedHorizontalCurveLoop(rawBoundary, b.Ctx, level.ProjectElevation, b.ShortCurveTol, requireClosed: true);
                explicitVerts = new List<(double X, double Y)>();
                foreach (Curve c in profileLoop)
                {
                    var p0 = c.GetEndPoint(0);
                    explicitVerts.Add((p0.X, p0.Y));
                }
            }
            else
            {
                profileLoop = null;
            }

            var rampSpec = ComputeRampBoundaryAndSlope(
                curveStartFt,
                curveEndFt,
                defaultWidthFt,
                level.ProjectElevation,
                baseOffsetFt,
                topElevFt,
                explicitHeightFt,
                explicitSlopeTan,
                explicitVerts,
                explicitArrow);

            if (profileLoop == null)
            {
                profileLoop = new CurveLoop();
                foreach (var edge in rampSpec.BoundaryEdgesFt)
                {
                    profileLoop.Append(Line.CreateBound(
                        new XYZ(edge.Start.X, edge.Start.Y, level.ProjectElevation),
                        new XYZ(edge.End.X, edge.End.Y, level.ProjectElevation)));
                }
            }

            var slopeArrowLine = Line.CreateBound(
                new XYZ(rampSpec.SlopeArrowTailFt.X, rampSpec.SlopeArrowTailFt.Y, level.ProjectElevation),
                new XYZ(rampSpec.SlopeArrowHeadFt.X, rampSpec.SlopeArrowHeadFt.Y, level.ProjectElevation));

            bool recreated = false;
            if (existing?.Element != null)
            {
                if (b.Doc.GetElement(existing.Element.Id) != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                    b.Doc.Delete(existing.Element.Id);
                }
                recreated = true;
            }

            var created = Floor.Create(
                b.Doc,
                new List<CurveLoop> { profileLoop },
                floorType.Id,
                level.Id,
                false,
                slopeArrowLine,
                rampSpec.SlopeTan);

            created.get_Parameter(BuiltInParameter.FLOOR_HEIGHTABOVELEVEL_PARAM)?.Set(baseOffsetFt);
            ApplyRampDefaultIfcExport(b, created, el, syncKey);

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private static ((double X, double Y) Origin, (double X, double Y) Dir) ResolveStairDirectionXy(Document doc, Stairs stairs)
        {
            try
            {
                var runIds = stairs.GetStairsRuns();
                if (runIds != null)
                {
                    foreach (var rid in runIds)
                    {
                        if (doc.GetElement(rid) is StairsRun run)
                        {
                            var path = run.GetStairsPath();
                            if (path != null)
                            {
                                var curves = path.ToList();
                                if (curves.Count > 0)
                                {
                                    var p0 = curves[0].GetEndPoint(0);
                                    var p1 = curves[curves.Count - 1].GetEndPoint(1);
                                    double dx = p1.X - p0.X;
                                    double dy = p1.Y - p0.Y;
                                    double len = Math.Sqrt(dx * dx + dy * dy);
                                    if (len > 1e-6)
                                        return ((p0.X, p0.Y), (dx / len, dy / len));
                                }
                            }
                        }
                    }
                }
            }
            catch { }

            var bb = stairs.get_BoundingBox(null);
            if (bb != null)
            {
                double cx = (bb.Min.X + bb.Max.X) * 0.5;
                double cy = (bb.Min.Y + bb.Max.Y) * 0.5;
                double sx = bb.Max.X - bb.Min.X;
                double sy = bb.Max.Y - bb.Min.Y;
                return sx >= sy ? ((cx, cy), (1.0, 0.0)) : ((cx, cy), (0.0, 1.0));
            }
            return ((0.0, 0.0), (1.0, 0.0));
        }

        private static (double X, double Y) ResolveRailingCentroidXy(Railing railing)
        {
            try
            {
                var path = railing.GetPath();
                if (path != null)
                {
                    double sumX = 0.0, sumY = 0.0;
                    int count = 0;
                    foreach (Curve c in path)
                    {
                        var mid = c.Evaluate(0.5, true);
                        sumX += mid.X;
                        sumY += mid.Y;
                        count++;
                    }
                    if (count > 0)
                        return (sumX / count, sumY / count);
                }
            }
            catch { }

            var bb = railing.get_BoundingBox(null);
            if (bb != null)
                return ((bb.Min.X + bb.Max.X) * 0.5, (bb.Min.Y + bb.Max.Y) * 0.5);
            return (0.0, 0.0);
        }

        private static void TrySetRailingHeightOffset(Railing railing, double offsetFt)
        {
            var p = railing?.get_Parameter(BuiltInParameter.STAIRS_RAILING_HEIGHT_OFFSET);
            if (p != null && !p.IsReadOnly)
                p.Set(offsetFt);
        }

        private static BimApplyItemResult UpsertRailing(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var railingType = ResolveRailingTypeForElement(b, el, syncKey);
            double baseOffsetFt = b.Ctx.ToFeet(GetDouble(el, "base_offset", 0.0));
            WarnRailingPartEditsIfPresent(b, el, syncKey);

            Element hostElem = null;
            var hostKey = JsonCodec.GetString(el, "host_sync_key");
            if (!string.IsNullOrWhiteSpace(hostKey))
            {
                if (!b.ElementsBySyncKey.TryGetValue(hostKey.Trim(), out hostElem))
                {
                    throw new BimmuxException(
                        "MISSING_HOST",
                        $"Railing host_sync_key '{hostKey}' not found in document.",
                        hint: "Ensure the host stair, floor, ramp, or roof exists in the same IR or is already tracked.",
                        retryable: false,
                        syncKey: syncKey,
                        field: "host_sync_key");
                }
            }

            bool hasPath = el.TryGetValue("path", out var pathObj) && pathObj is IList<object> rawPath && rawPath.Count > 0;

            // Mode 1: Stair-hosted railing (host is Stairs and no explicit freestanding path)
            if (!hasPath && hostElem is Stairs hostStairs)
            {
                string requestedSide = (JsonCodec.GetString(el, "side", "left") ?? "left").Trim().ToLowerInvariant();
                string placementStr = (JsonCodec.GetString(el, "placement_position", "treads") ?? "treads").Trim().ToLowerInvariant();
                var placementPos = placementStr == "stringer"
                    ? RailingPlacementPosition.Stringer
                    : RailingPlacementPosition.Treads;

                long stairsIdVal = hostStairs.Id.Value;

                if (existing?.Element is Railing existingStairRail && existingStairRail.IsValidObject && existingStairRail.HostId == hostStairs.Id)
                {
                    if (existingStairRail.GetTypeId() != railingType.Id)
                        existingStairRail.ChangeTypeId(railingType.Id);
                    TrySetRailingHeightOffset(existingStairRail, baseOffsetFt);
                    ApplyStairRailingInset(b, existingStairRail, el);
                    ApplyRailingFlip(existingStairRail, el);
                    return new BimApplyItemResult { Element = existingStairRail, Action = "updated_in_place" };
                }

                bool recreated = false;
                if (existing?.Element != null)
                {
                    if (b.Doc.GetElement(existing.Element.Id) != null)
                    {
                        WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                        b.Doc.Delete(existing.Element.Id);
                    }
                    recreated = true;
                }

                // 1) Try claiming a sibling side railing cached from an earlier Railing.Create on the same stair
                if (b.PendingStairSideRailings.TryGetValue(stairsIdVal, out var pendingList) && pendingList.Count > 0)
                {
                    int matchIdx = pendingList.FindIndex(p =>
                        (requestedSide == "both" || string.Equals(p.Side, requestedSide, StringComparison.OrdinalIgnoreCase)) &&
                        b.Doc.GetElement(p.Id) is Railing r && r.IsValidObject);
                    if (matchIdx < 0)
                        matchIdx = pendingList.FindIndex(p => b.Doc.GetElement(p.Id) is Railing r && r.IsValidObject);

                    if (matchIdx >= 0)
                    {
                        var claimed = pendingList[matchIdx];
                        pendingList.RemoveAt(matchIdx);
                        if (pendingList.Count == 0)
                            b.PendingStairSideRailings.Remove(stairsIdVal);

                        var claimedRailing = b.Doc.GetElement(claimed.Id) as Railing;
                        if (claimedRailing != null && claimedRailing.IsValidObject)
                        {
                            if (claimedRailing.GetTypeId() != railingType.Id)
                                claimedRailing.ChangeTypeId(railingType.Id);
                            TrySetRailingHeightOffset(claimedRailing, baseOffsetFt);
                            ApplyStairRailingInset(b, claimedRailing, el);
                            ApplyRailingFlip(claimedRailing, el);
                            return new BimApplyItemResult { Element = claimedRailing, Action = recreated ? "recreated" : "created" };
                        }
                    }
                }

                // 2) Collect any untracked railings already associated with hostStairs, else invoke Railing.Create(doc, stairsId, ...)
                var candidateIds = new List<ElementId>();
                try
                {
                    var assoc = hostStairs.GetAssociatedRailings();
                    if (assoc != null)
                    {
                        foreach (var rid in assoc)
                        {
                            if (b.Doc.GetElement(rid) is Railing r && r.IsValidObject && ElementTracker.TryRead(r) == null)
                                candidateIds.Add(rid);
                        }
                    }
                }
                catch { }

                if (candidateIds.Count == 0)
                {
                    var createdIds = Railing.Create(b.Doc, hostStairs.Id, railingType.Id, placementPos);
                    b.Doc.Regenerate();
                    if (createdIds != null)
                    {
                        foreach (var rid in createdIds)
                        {
                            if (b.Doc.GetElement(rid) is Railing r && r.IsValidObject)
                                candidateIds.Add(rid);
                        }
                    }
                }

                if (candidateIds.Count == 0)
                    throw new InvalidOperationException($"Revit created 0 railings for stair '{hostKey}'.");

                var (stairOrig, stairDir) = ResolveStairDirectionXy(b.Doc, hostStairs);
                var scored = new List<(long Id, double Cross)>();
                foreach (var cid in candidateIds)
                {
                    if (b.Doc.GetElement(cid) is Railing r)
                    {
                        var centroid = ResolveRailingCentroidXy(r);
                        var (_, cross) = ClassifyRailingSide(stairOrig, stairDir, centroid);
                        scored.Add((cid.Value, cross));
                    }
                }

                var (chosenIdVal, remainingToStash) = SelectRailingForSide(scored, requestedSide);
                var chosenRailing = b.Doc.GetElement(new ElementId(chosenIdVal)) as Railing
                    ?? throw new InvalidOperationException($"Selected stair railing {chosenIdVal} could not be resolved.");

                if (chosenRailing.GetTypeId() != railingType.Id)
                    chosenRailing.ChangeTypeId(railingType.Id);
                TrySetRailingHeightOffset(chosenRailing, baseOffsetFt);
                ApplyStairRailingInset(b, chosenRailing, el);
                ApplyRailingFlip(chosenRailing, el);

                if (remainingToStash.Count > 0)
                {
                    if (!b.PendingStairSideRailings.TryGetValue(stairsIdVal, out var stash))
                    {
                        stash = new List<(ElementId Id, string Side)>();
                        b.PendingStairSideRailings[stairsIdVal] = stash;
                    }
                    foreach (var rem in remainingToStash)
                        stash.Add((new ElementId(rem.Id), rem.Side));
                }
                else if (requestedSide == "both")
                {
                    // Ensure all created sides share the requested type and base offset
                    foreach (var cid in candidateIds)
                    {
                        if (cid.Value == chosenIdVal) continue;
                        if (b.Doc.GetElement(cid) is Railing otherR && otherR.IsValidObject)
                        {
                            if (otherR.GetTypeId() != railingType.Id)
                                otherR.ChangeTypeId(railingType.Id);
                            TrySetRailingHeightOffset(otherR, baseOffsetFt);
                            ApplyStairRailingInset(b, otherR, el);
                        }
                    }
                }

                return new BimApplyItemResult { Element = chosenRailing, Action = recreated ? "recreated" : "created" };
            }

            // Mode 2: Path-based railing (freestanding or hosted on Floor / RoofBase / sloped-floor Ramp)
            if (!hasPath)
                throw new ArgumentException($"Railing '{syncKey}' requires 'path' curves (or 'host_sync_key' referencing a stair).");

            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var curveLoop = BuildOpenOrClosedHorizontalCurveLoop(
                (IList<object>)el["path"],
                b.Ctx,
                level.ProjectElevation,
                b.ShortCurveTol,
                requireClosed: false);

            bool recreatedPath = false;
            if (existing?.Element is Railing existingRailing && existingRailing.IsValidObject)
            {
                try
                {
                    if (existingRailing.GetTypeId() != railingType.Id)
                        existingRailing.ChangeTypeId(railingType.Id);
                    existingRailing.SetPath(curveLoop);
                    TrySetRailingHeightOffset(existingRailing, baseOffsetFt);
                    if ((hostElem is Floor || hostElem is RoofBase) && existingRailing.HostId != hostElem.Id)
                    {
                        if (existingRailing.RailingCanBeHostedByElement(hostElem.Id))
                            existingRailing.HostId = hostElem.Id;
                    }
                    ApplyRailingFlip(existingRailing, el);
                    return new BimApplyItemResult { Element = existingRailing, Action = "updated_in_place" };
                }
                catch (Exception ex)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "railing_builder",
                        ["severity"] = "warning",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Railing.SetPath failed ({ex.Message}); recreating railing."
                    });
                    if (b.Doc.GetElement(existingRailing.Id) != null)
                    {
                        WarnIfHostedAnnotationsWillBeLost(b, existingRailing, syncKey);
                        b.Doc.Delete(existingRailing.Id);
                    }
                    recreatedPath = true;
                }
            }
            else if (existing?.Element != null)
            {
                if (b.Doc.GetElement(existing.Element.Id) != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                    b.Doc.Delete(existing.Element.Id);
                }
                recreatedPath = true;
            }

            var createdRailing = Railing.Create(b.Doc, curveLoop, railingType.Id, level.Id);
            TrySetRailingHeightOffset(createdRailing, baseOffsetFt);
            ApplyRailingFlip(createdRailing, el);

            if (hostElem is Floor || hostElem is RoofBase)
            {
                try
                {
                    if (createdRailing.RailingCanBeHostedByElement(hostElem.Id))
                        createdRailing.HostId = hostElem.Id;
                }
                catch (Exception ex)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "railing_builder",
                        ["severity"] = "warning",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Could not host railing '{syncKey}' on '{hostKey}': {ex.Message}"
                    });
                }
            }

            return new BimApplyItemResult { Element = createdRailing, Action = recreatedPath ? "recreated" : "created" };
        }
    }
}
