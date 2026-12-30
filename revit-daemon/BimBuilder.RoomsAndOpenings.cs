using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Spatial and opening builders: hosted openings, room separation lines, rooms, and areas.
    /// </summary>
    internal static partial class BimBuilder
    {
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
    }
}
