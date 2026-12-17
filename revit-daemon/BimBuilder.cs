using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;
using Autodesk.Revit.DB.Structure;

namespace Bimpipe.RevitDaemon
{
    internal sealed class BimApplyItemResult
    {
        public Element Element { get; set; }
        public string Action { get; set; } // created, updated_in_place, recreated
        public bool UsedMeshFallback { get; set; }
    }

    /// <summary>
    /// Manages a single Revit TransactionGroup with a pauseable/resumable inner Transaction
    /// so SketchEditScope can run outside an active Transaction while keeping the entire
    /// apply batch assimilated into one atomic Revit Undo operation.
    /// </summary>
    internal sealed class BatchTransactionContext : IDisposable
    {
        private readonly Document _doc;
        private readonly string _groupName;
        private readonly List<Dictionary<string, object>> _warnings;
        private readonly bool _autoResolveErrors;
        private TransactionGroup _group;
        private Transaction _tx;
        private BimpipeFailuresPreprocessor _preprocessor;
        private int _txIndex;
        private bool _completed;

        public BatchTransactionContext(
            Document doc,
            string groupName,
            List<Dictionary<string, object>> warnings,
            bool autoResolveErrors = false)
        {
            _doc = doc;
            _groupName = groupName;
            _warnings = warnings;
            _autoResolveErrors = autoResolveErrors;
        }

        public void Start()
        {
            _group = new TransactionGroup(_doc, _groupName);
            _group.Start();
            EnsureTransactionStarted();
        }

        public bool RunOutsideTransaction(Func<bool> scopeAction)
        {
            CommitActiveTransaction();
            try
            {
                return scopeAction();
            }
            finally
            {
                EnsureTransactionStarted();
            }
        }

        public void Complete()
        {
            CommitActiveTransaction();
            if (_group != null && _group.HasStarted() && !_group.HasEnded())
                _group.Assimilate();
            _completed = true;
        }

        private void EnsureTransactionStarted()
        {
            if (_tx != null && _tx.HasStarted() && !_tx.HasEnded())
                return;

            _txIndex++;
            string txName = _txIndex == 1 ? _groupName : $"{_groupName} (part {_txIndex})";
            _tx = new Transaction(_doc, txName);
            _preprocessor = new BimpipeFailuresPreprocessor(_autoResolveErrors);
            var opts = _tx.GetFailureHandlingOptions();
            opts.SetFailuresPreprocessor(_preprocessor);
            opts.SetClearAfterRollback(true);
            _tx.SetFailureHandlingOptions(opts);
            _tx.Start();
        }

        private void CommitActiveTransaction()
        {
            if (_tx == null) return;

            TransactionStatus status = TransactionStatus.Uninitialized;
            try
            {
                if (_tx.HasStarted() && !_tx.HasEnded())
                {
                    status = _tx.Commit();
                    if (_preprocessor != null && _preprocessor.CapturedWarnings.Count > 0)
                        _warnings.AddRange(_preprocessor.CapturedWarnings);
                }
                else
                {
                    status = TransactionStatus.Committed;
                }
            }
            finally
            {
                _tx.Dispose();
                _tx = null;
                _preprocessor = null;
            }

            if (status != TransactionStatus.Committed)
                throw new InvalidOperationException("Revit transaction finished with status: " + status);
        }

        public void Dispose()
        {
            if (!_completed)
            {
                if (_tx != null)
                {
                    try
                    {
                        if (_tx.HasStarted() && !_tx.HasEnded())
                            _tx.RollBack();
                    }
                    catch { }
                    try { _tx.Dispose(); } catch { }
                    _tx = null;
                }

                if (_group != null)
                {
                    try
                    {
                        if (_group.HasStarted() && !_group.HasEnded())
                            _group.RollBack();
                    }
                    catch { }
                    try { _group.Dispose(); } catch { }
                    _group = null;
                }
            }
            else
            {
                try { _tx?.Dispose(); } catch { }
                try { _group?.Dispose(); } catch { }
                _tx = null;
                _group = null;
            }
        }
    }

    /// <summary>
    /// Creates and updates MVP BIM elements from Scene/BIM IR v0.1 objects,
    /// using patterns referenced from mcneel/rhino.inside-revit.
    /// </summary>
    internal sealed class BimBuilder
    {
        private readonly Document _doc;
        private readonly CoordContext _ctx;
        private readonly bool _fallbackTypes;
        private readonly string _baseDir;
        private readonly List<Dictionary<string, object>> _warnings;
        private readonly BatchTransactionContext _txContext;
        private readonly double _shortCurveTol;

        private readonly Dictionary<string, Level> _levelsByName = new Dictionary<string, Level>(StringComparer.OrdinalIgnoreCase);
        private readonly Dictionary<string, Level> _levelsBySyncKey = new Dictionary<string, Level>(StringComparer.Ordinal);
        private readonly Dictionary<string, Element> _elementsBySyncKey = new Dictionary<string, Element>(StringComparer.Ordinal);

        private readonly List<WallType> _wallTypes;
        private readonly List<FloorType> _floorTypes;
        private readonly List<CeilingType> _ceilingTypes;
        private readonly List<RoofType> _roofTypes;
        private readonly List<ToposolidType> _toposolidTypes;
        private readonly List<FamilySymbol> _familySymbols;
        private readonly Dictionary<string, Material> _materialsByName;
        private readonly Dictionary<string, Workset> _worksetsByName;
        private readonly Dictionary<string, Phase> _phasesByName;

        public BimBuilder(
            Document doc,
            CoordContext ctx,
            bool fallbackTypes,
            string baseDir,
            Dictionary<string, TrackRecord> existingTracked,
            List<Dictionary<string, object>> warnings,
            BatchTransactionContext txContext = null)
        {
            _doc = doc;
            _ctx = ctx;
            _fallbackTypes = fallbackTypes;
            _baseDir = baseDir;
            _warnings = warnings;
            _txContext = txContext;
            _shortCurveTol = doc.Application.ShortCurveTolerance;

            foreach (Level lvl in new FilteredElementCollector(doc).OfClass(typeof(Level)))
            {
                if (!string.IsNullOrEmpty(lvl.Name) && !_levelsByName.ContainsKey(lvl.Name))
                    _levelsByName[lvl.Name] = lvl;
            }

            foreach (var kv in existingTracked)
            {
                _elementsBySyncKey[kv.Key] = kv.Value.Element;
                if (kv.Value.Element is Level trackedLvl)
                    _levelsBySyncKey[kv.Key] = trackedLvl;
            }

            _wallTypes = new FilteredElementCollector(doc).OfClass(typeof(WallType)).Cast<WallType>().ToList();
            _floorTypes = new FilteredElementCollector(doc).OfClass(typeof(FloorType)).Cast<FloorType>().ToList();
            _ceilingTypes = new FilteredElementCollector(doc).OfClass(typeof(CeilingType)).Cast<CeilingType>().ToList();
            _roofTypes = new FilteredElementCollector(doc).OfClass(typeof(RoofType)).Cast<RoofType>().ToList();
            _toposolidTypes = new FilteredElementCollector(doc).OfClass(typeof(ToposolidType)).Cast<ToposolidType>().ToList();
            _familySymbols = new FilteredElementCollector(doc).OfClass(typeof(FamilySymbol)).Cast<FamilySymbol>().ToList();

            _materialsByName = new Dictionary<string, Material>(StringComparer.OrdinalIgnoreCase);
            foreach (Material m in new FilteredElementCollector(doc).OfClass(typeof(Material)))
            {
                if (!string.IsNullOrEmpty(m.Name) && !_materialsByName.ContainsKey(m.Name))
                    _materialsByName[m.Name] = m;
            }

            _worksetsByName = new Dictionary<string, Workset>(StringComparer.OrdinalIgnoreCase);
            if (doc.IsWorkshared)
            {
                foreach (Workset ws in new FilteredWorksetCollector(doc).OfKind(WorksetKind.UserWorkset))
                {
                    if (!string.IsNullOrEmpty(ws.Name) && !_worksetsByName.ContainsKey(ws.Name))
                        _worksetsByName[ws.Name] = ws;
                }
            }

            _phasesByName = new Dictionary<string, Phase>(StringComparer.OrdinalIgnoreCase);
            if (doc.Phases != null)
            {
                foreach (Phase ph in doc.Phases)
                {
                    if (!string.IsNullOrEmpty(ph.Name) && !_phasesByName.ContainsKey(ph.Name))
                        _phasesByName[ph.Name] = ph;
                }
            }
        }

        public BimApplyItemResult Upsert(
            Dictionary<string, object> el,
            TrackRecord existing,
            bool applyAnnotations,
            bool applyColors)
        {
            var kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);

            BimApplyItemResult res;
            switch (kind)
            {
                case "level": res = UpsertLevel(el, existing); break;
                case "grid": res = UpsertGrid(el, existing); break;
                case "wall": res = UpsertWall(el, existing); break;
                case "floor": res = UpsertFloor(el, existing); break;
                case "ceiling": res = UpsertCeiling(el, existing); break;
                case "roof": res = UpsertRoof(el, existing); break;
                case "column": res = UpsertColumn(el, existing); break;
                case "beam": res = UpsertBeam(el, existing); break;
                case "opening": res = UpsertOpening(el, existing); break;
                case "family_instance": res = UpsertFamilyInstance(el, existing); break;
                case "component_family": res = UpsertComponentFamily(el, existing); break;
                case "direct_shape": res = UpsertDirectShape(el, existing); break;
                case "toposolid": res = UpsertToposolid(el, existing); break;
                case "room": res = UpsertRoom(el, existing); break;
                case "area": res = UpsertArea(el, existing); break;
                default:
                    throw new NotSupportedException($"Apply for IR kind '{kind}' is not implemented in daemon v0.1.");
            }

            if (res.Element != null)
            {
                _elementsBySyncKey[syncKey] = res.Element;
                if (res.Element is Level lvl)
                {
                    _levelsBySyncKey[syncKey] = lvl;
                    if (!string.IsNullOrEmpty(lvl.Name))
                        _levelsByName[lvl.Name] = lvl;
                }

                ApplyParametersAndAnnotations(res.Element, el, applyAnnotations, applyColors);
            }

            return res;
        }

        private BimApplyItemResult UpsertLevel(Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            double elevFt = _ctx.ToFeet(Convert.ToDouble(el["elevation"])) + _ctx.OriginFeet.Z;
            string name = JsonCodec.GetString(el, "name");
            bool createView = JsonCodec.GetBool(el, "create_view", false);

            if (existing?.Element is Level existingLvl)
            {
                existingLvl.Elevation = elevFt;
                if (!string.IsNullOrEmpty(name) && existingLvl.Name != name)
                    existingLvl.Name = name;
                if (createView)
                    EnsureFloorPlanViewForLevel(existingLvl, syncKey);
                return new BimApplyItemResult { Element = existingLvl, Action = "updated_in_place" };
            }

            // Adopt an untracked template level if its name matches exactly
            if (!string.IsNullOrEmpty(name) && _levelsByName.TryGetValue(name, out var namedLvl) && ElementTracker.TryRead(namedLvl) == null)
            {
                namedLvl.Elevation = elevFt;
                if (createView)
                    EnsureFloorPlanViewForLevel(namedLvl, syncKey);
                return new BimApplyItemResult { Element = namedLvl, Action = "updated_in_place" };
            }

            var created = Level.Create(_doc, elevFt);
            if (!string.IsNullOrEmpty(name))
                created.Name = name;
            if (createView)
                EnsureFloorPlanViewForLevel(created, syncKey);
            return new BimApplyItemResult { Element = created, Action = "created" };
        }

        private void EnsureFloorPlanViewForLevel(Level lvl, string syncKey)
        {
            if (lvl == null) return;
            bool hasPlan = new FilteredElementCollector(_doc)
                .OfClass(typeof(ViewPlan))
                .Cast<ViewPlan>()
                .Any(v => !v.IsTemplate && v.ViewType == ViewType.FloorPlan && v.GenLevel != null && v.GenLevel.Id == lvl.Id);
            if (hasPlan) return;

            var floorPlanVft = new FilteredElementCollector(_doc)
                .OfClass(typeof(ViewFamilyType))
                .Cast<ViewFamilyType>()
                .FirstOrDefault(vft => vft.ViewFamily == ViewFamily.FloorPlan);

            if (floorPlanVft == null)
            {
                _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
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
                ViewPlan.Create(_doc, floorPlanVft.Id, lvl.Id);
            }
            catch (Exception ex)
            {
                _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "level_view",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Failed creating FloorPlan view for level '{lvl.Name}': {ex.Message}"
                });
            }
        }

        private BimApplyItemResult UpsertGrid(Dictionary<string, object> el, TrackRecord existing)
        {
            var curve = GeometryConverter.ToRevitCurve(JsonCodec.GetObject(el, "curve"), _ctx, _shortCurveTol);
            string name = JsonCodec.GetString(el, "name");

            bool recreated = false;
            if (existing?.Element is Grid existingGrid)
            {
                if (CurvesMatch(existingGrid.Curve, curve))
                {
                    if (!string.IsNullOrEmpty(name) && existingGrid.Name != name)
                        existingGrid.Name = name;
                    return new BimApplyItemResult { Element = existingGrid, Action = "updated_in_place" };
                }

                _doc.Delete(existingGrid.Id);
                recreated = true;
            }

            Grid created;
            if (curve is Line line)
                created = Grid.Create(_doc, line);
            else if (curve is Arc arc)
                created = Grid.Create(_doc, arc);
            else
                throw new ArgumentException("Grid curve must be 'line' or 'arc'.");

            if (!string.IsNullOrEmpty(name))
                created.Name = name;

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private BimApplyItemResult UpsertWall(Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var baseLevel = ResolveLevel(JsonCodec.GetString(el, "level"), syncKey);
            var topLevelName = JsonCodec.GetString(el, "top_level");
            Level topLevel = !string.IsNullOrEmpty(topLevelName) ? ResolveLevel(topLevelName, syncKey) : null;

            bool hasCurtainLines =
                (el.TryGetValue("curtain_u_offsets", out var cuObj) && cuObj is IList<object> cuList && cuList.Count > 0) ||
                (el.TryGetValue("curtain_v_offsets", out var cvObj) && cvObj is IList<object> cvList && cvList.Count > 0);

            var wallType = ResolveWallType(JsonCodec.GetString(el, "type_name"), syncKey, preferCurtain: hasCurtainLines);
            bool structural = JsonCodec.GetBool(el, "structural", false);
            bool flipped = JsonCodec.GetBool(el, "flipped", false);
            double baseOffsetFt = _ctx.ToFeet(GetDouble(el, "base_offset", 0.0));
            double topOffsetFt = _ctx.ToFeet(GetDouble(el, "top_offset", 0.0));

            // Wall (Profile) path — RiR Add Wall (Profile): Wall.Create(doc, IList<Curve> profile, ...)
            if (el.TryGetValue("profile", out var profObj) && profObj is IList<object> rawProfile && rawProfile.Count > 0)
            {
                var profileLoop = GeometryConverter.ToRevitCurveLoop(rawProfile, _ctx, _shortCurveTol);
                var profileCurves = profileLoop.ToList();

                bool recreated = false;
                if (existing?.Element is Wall oldProfileWall)
                {
                    _doc.Delete(oldProfileWall.Id);
                    recreated = true;
                }

                var profileWall = Wall.Create(_doc, profileCurves, wallType.Id, baseLevel.Id, structural);
                if (flipped)
                {
                    try { profileWall.Flip(); } catch { }
                }

                var locLineProf = JsonCodec.GetString(el, "location_line");
                if (!string.IsNullOrEmpty(locLineProf))
                {
                    int? val = MapWallLocationLine(locLineProf);
                    if (val.HasValue)
                        profileWall.get_Parameter(BuiltInParameter.WALL_KEY_REF_PARAM)?.Set(val.Value);
                }

                if (hasCurtainLines)
                    ApplyCurtainGridDivisions(profileWall, el, baseLevel.Elevation + baseOffsetFt, syncKey);

                return new BimApplyItemResult { Element = profileWall, Action = recreated ? "recreated" : "created" };
            }

            var curve = GeometryConverter.ToRevitCurve(JsonCodec.GetObject(el, "curve"), _ctx, _shortCurveTol);

            double heightFt;
            if (el.TryGetValue("height", out var hObj) && hObj != null)
                heightFt = _ctx.ToFeet(Convert.ToDouble(hObj));
            else if (topLevel != null)
                heightFt = Math.Max(topLevel.Elevation - baseLevel.Elevation, _ctx.ToFeet(300.0));
            else
                heightFt = _ctx.ToFeet(3000.0);

            Wall wall;
            string action;

            if (existing?.Element is Wall existingWall && !hasCurtainLines)
            {
                wall = existingWall;
                if (wall.GetTypeId() != wallType.Id)
                    wall.ChangeTypeId(wallType.Id);

                if (wall.Location is LocationCurve lc)
                {
                    bool join0 = WallUtils.IsWallJoinAllowedAtEnd(wall, 0);
                    bool join1 = WallUtils.IsWallJoinAllowedAtEnd(wall, 1);
                    WallUtils.DisallowWallJoinAtEnd(wall, 0);
                    WallUtils.DisallowWallJoinAtEnd(wall, 1);
                    lc.Curve = curve;
                    _doc.Regenerate();
                    if (join0) WallUtils.AllowWallJoinAtEnd(wall, 0);
                    if (join1) WallUtils.AllowWallJoinAtEnd(wall, 1);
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
                    _doc.Delete(existingWallRec.Id);
                    recreated = true;
                }
                wall = Wall.Create(_doc, curve, wallType.Id, baseLevel.Id, heightFt, baseOffsetFt, flipped, structural);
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
                ApplyCurtainGridDivisions(wall, el, baseLevel.Elevation + baseOffsetFt, syncKey);

            return new BimApplyItemResult { Element = wall, Action = action };
        }

        private void ApplyCurtainGridDivisions(Wall wall, Dictionary<string, object> el, double baseZFt, string syncKey)
        {
            _doc.Regenerate();
            var grid = wall.CurtainGrid;
            if (grid == null)
            {
                _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "curtain_grid",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Wall '{wall.WallType?.Name}' has no CurtainGrid; choose a Curtain WallType to apply curtain_u_offsets/curtain_v_offsets."
                });
                return;
            }

            var lc = wall.Location as LocationCurve;
            var baseCurve = lc?.Curve;
            if (baseCurve == null) return;

            double heightFt = wall.get_Parameter(BuiltInParameter.WALL_USER_HEIGHT_PARAM)?.AsDouble() ?? _ctx.ToFeet(3000.0);
            XYZ midCurvePt = baseCurve.Evaluate(0.5, true);

            // U-grid lines are horizontal lines at specified heights above baseZFt
            if (el.TryGetValue("curtain_u_offsets", out var uObj) && uObj is IList<object> uList)
            {
                foreach (var rawU in uList)
                {
                    try
                    {
                        double uFt = _ctx.ToFeet(Convert.ToDouble(rawU));
                        var pt = new XYZ(midCurvePt.X, midCurvePt.Y, baseZFt + uFt);
                        grid.AddGridLine(true, pt, false);
                    }
                    catch (Exception ex)
                    {
                        _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "curtain_grid",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["message"] = $"CurtainGrid U-line at {rawU} skipped: {ex.Message}"
                        });
                    }
                }
            }

            // V-grid lines are vertical mullions along wall curve length
            if (el.TryGetValue("curtain_v_offsets", out var vObj) && vObj is IList<object> vList)
            {
                double totalLen = baseCurve.Length;
                foreach (var rawV in vList)
                {
                    try
                    {
                        double vFt = _ctx.ToFeet(Convert.ToDouble(rawV));
                        if (vFt <= 0.05 || vFt >= totalLen - 0.05) continue;
                        double norm = vFt / totalLen;
                        var curvePt = baseCurve.Evaluate(norm, true);
                        var pt = new XYZ(curvePt.X, curvePt.Y, baseZFt + heightFt * 0.5);
                        grid.AddGridLine(false, pt, false);
                    }
                    catch (Exception ex)
                    {
                        _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "curtain_grid",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["message"] = $"CurtainGrid V-line at {rawV} skipped: {ex.Message}"
                        });
                    }
                }
            }
        }

        private BimApplyItemResult UpsertFloor(Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(JsonCodec.GetString(el, "level"), syncKey);
            var floorType = ResolveFloorType(JsonCodec.GetString(el, "type_name"), syncKey);
            double offsetFt = _ctx.ToFeet(GetDouble(el, "offset", 0.0));
            bool structural = JsonCodec.GetBool(el, "structural", false);

            var loops = BuildLoopsWithOpenings(el);

            var levelId = level.Id;
            var floorTypeId = floorType.Id;

            bool recreated = false;
            if (existing?.Element is Floor existingFloor)
            {
                var floorId = existingFloor.Id;
                var sketchId = existingFloor.SketchId;

                if (_txContext != null && sketchId != null && sketchId != ElementId.InvalidElementId)
                {
                    bool sketchOk = _txContext.RunOutsideTransaction(() =>
                        TryUpdateSketchInPlace(_doc, sketchId, loops, syncKey, _warnings));

                    if (sketchOk)
                    {
                        var updatedFloor = _doc.GetElement(floorId) as Floor;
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

                if (_doc.GetElement(floorId) != null)
                    _doc.Delete(floorId);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                _doc.Delete(existing.Element.Id);
                recreated = true;
            }

            var created = Floor.Create(_doc, loops, floorTypeId, levelId);
            created.get_Parameter(BuiltInParameter.FLOOR_HEIGHTABOVELEVEL_PARAM)?.Set(offsetFt);
            created.get_Parameter(BuiltInParameter.FLOOR_PARAM_IS_STRUCTURAL)?.Set(structural ? 1 : 0);

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private BimApplyItemResult UpsertCeiling(Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(JsonCodec.GetString(el, "level"), syncKey);
            var ceilingType = ResolveCeilingType(JsonCodec.GetString(el, "type_name"), syncKey);
            double offsetFt = _ctx.ToFeet(GetDouble(el, "offset", 2700.0));

            var loops = BuildLoopsWithOpenings(el);

            var levelId = level.Id;
            var ceilingTypeId = ceilingType.Id;

            bool recreated = false;
            if (existing?.Element is Ceiling existingCeiling)
            {
                var ceilingId = existingCeiling.Id;
                var sketchId = existingCeiling.SketchId;

                if (_txContext != null && sketchId != null && sketchId != ElementId.InvalidElementId)
                {
                    bool sketchOk = _txContext.RunOutsideTransaction(() =>
                        TryUpdateSketchInPlace(_doc, sketchId, loops, syncKey, _warnings));

                    if (sketchOk)
                    {
                        var updatedCeiling = _doc.GetElement(ceilingId) as Ceiling;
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

                if (_doc.GetElement(ceilingId) != null)
                    _doc.Delete(ceilingId);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                _doc.Delete(existing.Element.Id);
                recreated = true;
            }

            var created = Ceiling.Create(_doc, loops, ceilingTypeId, levelId);
            created.get_Parameter(BuiltInParameter.CEILING_HEIGHTABOVELEVEL_PARAM)?.Set(offsetFt);

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private BimApplyItemResult UpsertRoof(Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(JsonCodec.GetString(el, "level"), syncKey);
            var roofType = ResolveRoofType(JsonCodec.GetString(el, "type_name"), syncKey);
            double offsetFt = _ctx.ToFeet(GetDouble(el, "offset", 0.0));
            double? slopeDeg = TryGetOptionalDouble(el, "slope_deg");

            var loops = BuildLoopsWithOpenings(el);

            var levelId = level.Id;
            var roofTypeId = roofType.Id;

            bool recreated = false;
            if (existing?.Element is FootPrintRoof existingRoof)
            {
                var roofId = existingRoof.Id;
                ElementId roofSketchId = existingRoof
                    .GetDependentElements(new ElementClassFilter(typeof(Sketch)))
                    .FirstOrDefault();

                if (_txContext != null && roofSketchId != null && roofSketchId != ElementId.InvalidElementId)
                {
                    var outerOnly = new List<CurveLoop> { loops[0] };
                    bool sketchOk = _txContext.RunOutsideTransaction(() =>
                        TryUpdateSketchInPlace(_doc, roofSketchId, outerOnly, syncKey, _warnings, createdCurves =>
                        {
                            var roofInScope = _doc.GetElement(roofId) as FootPrintRoof;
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
                        var updatedRoof = _doc.GetElement(roofId) as FootPrintRoof;
                        if (updatedRoof != null)
                        {
                            // Remove stale untracked inline openings before re-cutting current openings[]
                            var staleOpenings = updatedRoof
                                .GetDependentElements(new ElementClassFilter(typeof(Opening)))
                                .Where(oid =>
                                {
                                    var opEl = _doc.GetElement(oid);
                                    return opEl != null && ElementTracker.TryRead(opEl) == null;
                                })
                                .ToList();
                            if (staleOpenings.Count > 0)
                            {
                                try { _doc.Delete(staleOpenings); } catch { }
                            }

                            if (updatedRoof.GetTypeId() != roofTypeId)
                                updatedRoof.ChangeTypeId(roofTypeId);
                            var lvlParam = updatedRoof.get_Parameter(BuiltInParameter.ROOF_BASE_LEVEL_PARAM)
                                ?? updatedRoof.get_Parameter(BuiltInParameter.ROOF_CONSTRAINT_LEVEL_PARAM);
                            if (lvlParam != null && !lvlParam.IsReadOnly && updatedRoof.LevelId != levelId)
                                lvlParam.Set(levelId);
                            updatedRoof.get_Parameter(BuiltInParameter.ROOF_LEVEL_OFFSET_PARAM)?.Set(offsetFt);

                            CutRoofOpenings(updatedRoof, loops, syncKey);
                            return new BimApplyItemResult { Element = updatedRoof, Action = "updated_in_place" };
                        }
                    }
                }

                if (_doc.GetElement(roofId) != null)
                    _doc.Delete(roofId);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                _doc.Delete(existing.Element.Id);
                recreated = true;
            }

            var curveArray = new CurveArray();
            foreach (var c in loops[0])
                curveArray.Append(c);

            var freshLevel = _doc.GetElement(levelId) as Level ?? level;
            var freshRoofType = _doc.GetElement(roofTypeId) as RoofType ?? roofType;
            ModelCurveArray mapping = new ModelCurveArray();
            var created = _doc.Create.NewFootPrintRoof(curveArray, freshLevel, freshRoofType, out mapping);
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
                        _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "roof_slope",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["message"] = $"Failed setting roof slope ({slopeDeg.Value} deg): {ex.Message}"
                        });
                    }
                }
            }

            CutRoofOpenings(created, loops, syncKey);

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private void CutRoofOpenings(FootPrintRoof roof, IList<CurveLoop> loops, string syncKey)
        {
            if (roof == null || loops == null || loops.Count <= 1) return;
            _doc.Regenerate();
            for (int i = 1; i < loops.Count; i++)
            {
                try
                {
                    var opArr = new CurveArray();
                    foreach (var c in loops[i])
                        opArr.Append(c);
                    _doc.Create.NewOpening(roof, opArr, true);
                }
                catch (Exception ex)
                {
                    _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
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

            using (var scope = new SketchEditScope(doc, "bimpipe edit sketch"))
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

                    using (var stx = new Transaction(doc, "bimpipe update sketch curves"))
                    {
                        var txPrep = new BimpipeFailuresPreprocessor(false);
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

                    var commitPrep = new BimpipeFailuresPreprocessor(false);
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

        private BimApplyItemResult UpsertColumn(Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(JsonCodec.GetString(el, "level"), syncKey);
            var topLevelName = JsonCodec.GetString(el, "top_level");
            Level topLevel = !string.IsNullOrEmpty(topLevelName) ? ResolveLevel(topLevelName, syncKey) : null;
            bool structural = JsonCodec.GetBool(el, "structural", true);
            var basePt = _ctx.ToRevitXyz(GeometryConverter.GetList(el, "base_point"));
            double rotDeg = GetDouble(el, "rotation_deg", 0.0);

            XYZ topPt = null;
            if (el.TryGetValue("top_point", out var tpObj) && tpObj is IList<object> tpList && tpList.Count == 3)
                topPt = _ctx.ToRevitXyz(tpList);

            bool isSlanted = false;
            if (topPt != null)
            {
                double dx = topPt.X - basePt.X;
                double dy = topPt.Y - basePt.Y;
                double horizDist = Math.Sqrt(dx * dx + dy * dy);
                if (horizDist > 1e-4 && basePt.DistanceTo(topPt) > _shortCurveTol)
                    isSlanted = true;
            }

            double? heightFt = null;
            double? rawHeight = TryGetOptionalDouble(el, "height");
            if (rawHeight.HasValue && rawHeight.Value > 0.0)
            {
                heightFt = _ctx.ToFeet(rawHeight.Value);
            }
            else if (topPt != null && !isSlanted)
            {
                double dz = topPt.Z - basePt.Z;
                if (dz > _shortCurveTol)
                    heightFt = dz;
            }

            var symbol = ResolveFamilySymbol(
                JsonCodec.GetString(el, "family_name"),
                JsonCodec.GetString(el, "type_name"),
                (structural || isSlanted) ? BuiltInCategory.OST_StructuralColumns : BuiltInCategory.OST_Columns,
                syncKey,
                altCategory: (structural || isSlanted) ? BuiltInCategory.OST_Columns : BuiltInCategory.OST_StructuralColumns);

            if (!symbol.IsActive)
            {
                symbol.Activate();
                _doc.Regenerate();
            }

            FamilyInstance col;
            string action;

            if (isSlanted)
            {
                var slantLine = Line.CreateBound(basePt, topPt);
                if (existing?.Element is FamilyInstance existingSlanted && existingSlanted.Location is LocationCurve existingLc)
                {
                    col = existingSlanted;
                    if (col.GetTypeId() != symbol.Id)
                        col.ChangeTypeId(symbol.Id);
                    existingLc.Curve = slantLine;
                    var baseLvlParam = col.get_Parameter(BuiltInParameter.FAMILY_BASE_LEVEL_PARAM);
                    if (baseLvlParam != null && !baseLvlParam.IsReadOnly && col.LevelId != level.Id)
                        baseLvlParam.Set(level.Id);
                    action = "updated_in_place";
                }
                else
                {
                    bool recreated = false;
                    if (existing?.Element != null)
                    {
                        _doc.Delete(existing.Element.Id);
                        recreated = true;
                    }
                    col = _doc.Create.NewFamilyInstance(slantLine, symbol, level, StructuralType.Column);
                    action = recreated ? "recreated" : "created";
                }

                if (Math.Abs(rotDeg) > 1e-6)
                {
                    var rotParam = col.get_Parameter(BuiltInParameter.STRUCTURAL_BEND_DIR_ANGLE);
                    if (rotParam != null && !rotParam.IsReadOnly)
                        rotParam.Set(rotDeg * Math.PI / 180.0);
                }

                return new BimApplyItemResult { Element = col, Action = action };
            }

            // Vertical column path
            if (existing?.Element is FamilyInstance existingCol && existingCol.Location is LocationPoint lp)
            {
                col = existingCol;
                if (col.GetTypeId() != symbol.Id)
                    col.ChangeTypeId(symbol.Id);

                ApplyVerticalColumnLevels(col, level, topLevel, heightFt);

                var curPt = (col.Location as LocationPoint)?.Point ?? lp.Point;
                var deltaXy = new XYZ(basePt.X - curPt.X, basePt.Y - curPt.Y, 0.0);
                if (deltaXy.GetLength() > 1e-6)
                    ElementTransformUtils.MoveElement(_doc, col.Id, deltaXy);

                double targetRad = rotDeg * Math.PI / 180.0;
                double currentRad = (col.Location as LocationPoint)?.Rotation ?? lp.Rotation;
                double deltaRad = NormalizeAngleRad(targetRad - currentRad);
                if (Math.Abs(deltaRad) > 1e-6)
                {
                    var pivot = (col.Location as LocationPoint)?.Point ?? new XYZ(basePt.X, basePt.Y, curPt.Z);
                    var axis = Line.CreateBound(pivot, pivot + XYZ.BasisZ);
                    ElementTransformUtils.RotateElement(_doc, col.Id, axis, deltaRad);
                }

                action = "updated_in_place";
            }
            else
            {
                bool recreated = false;
                if (existing?.Element != null)
                {
                    _doc.Delete(existing.Element.Id);
                    recreated = true;
                }

                col = _doc.Create.NewFamilyInstance(
                    basePt,
                    symbol,
                    level,
                    structural ? StructuralType.Column : StructuralType.NonStructural);

                ApplyVerticalColumnLevels(col, level, topLevel, heightFt);

                if (Math.Abs(rotDeg) > 1e-6)
                {
                    var pivot = (col.Location as LocationPoint)?.Point ?? basePt;
                    var axis = Line.CreateBound(pivot, pivot + XYZ.BasisZ);
                    ElementTransformUtils.RotateElement(_doc, col.Id, axis, rotDeg * Math.PI / 180.0);
                }
                action = recreated ? "recreated" : "created";
            }

            return new BimApplyItemResult { Element = col, Action = action };
        }

        private void ApplyVerticalColumnLevels(FamilyInstance col, Level baseLevel, Level topLevel, double? heightFt)
        {
            var baseLvlParam = col.get_Parameter(BuiltInParameter.FAMILY_BASE_LEVEL_PARAM);
            var baseOffParam = col.get_Parameter(BuiltInParameter.FAMILY_BASE_LEVEL_OFFSET_PARAM);
            var topLvlParam = col.get_Parameter(BuiltInParameter.FAMILY_TOP_LEVEL_PARAM);
            var topOffParam = col.get_Parameter(BuiltInParameter.FAMILY_TOP_LEVEL_OFFSET_PARAM);

            double baseOffFt = baseOffParam?.AsDouble() ?? 0.0;

            bool hasTopTarget = topLevel != null || (heightFt.HasValue && heightFt.Value > 0.0);
            Level targetTopLvl = topLevel ?? baseLevel;
            double targetTopOff = topLevel != null ? 0.0 : (baseOffFt + (heightFt ?? 0.0));

            double curTopZ = double.MaxValue;
            if (topLvlParam != null)
            {
                var curTopId = topLvlParam.AsElementId();
                var curTopLvl = (curTopId != null && curTopId != ElementId.InvalidElementId) ? _doc.GetElement(curTopId) as Level : null;
                if (curTopLvl != null)
                    curTopZ = curTopLvl.Elevation + (topOffParam?.AsDouble() ?? 0.0);
            }

            double targetBaseZ = baseLevel.Elevation + baseOffFt;

            void SetBase()
            {
                if (baseLvlParam != null && !baseLvlParam.IsReadOnly && baseLvlParam.AsElementId() != baseLevel.Id)
                    baseLvlParam.Set(baseLevel.Id);
            }

            void SetTop()
            {
                if (!hasTopTarget) return;
                if (topLvlParam != null && !topLvlParam.IsReadOnly && topOffParam != null && !topOffParam.IsReadOnly)
                {
                    double curOff = topOffParam.AsDouble();
                    if (targetTopOff > curOff)
                    {
                        topOffParam.Set(targetTopOff);
                        if (topLvlParam.AsElementId() != targetTopLvl.Id)
                            topLvlParam.Set(targetTopLvl.Id);
                    }
                    else
                    {
                        if (topLvlParam.AsElementId() != targetTopLvl.Id)
                            topLvlParam.Set(targetTopLvl.Id);
                        topOffParam.Set(targetTopOff);
                    }
                }
                else
                {
                    if (topLvlParam != null && !topLvlParam.IsReadOnly)
                        topLvlParam.Set(targetTopLvl.Id);
                    if (topOffParam != null && !topOffParam.IsReadOnly)
                        topOffParam.Set(targetTopOff);
                }
            }

            // Avoid momentarily placing top <= base when moving a column upward between levels
            if (hasTopTarget && targetBaseZ >= curTopZ - 1e-4)
            {
                SetTop();
                SetBase();
            }
            else
            {
                SetBase();
                SetTop();
            }
        }

        private BimApplyItemResult UpsertBeam(Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(JsonCodec.GetString(el, "level"), syncKey);
            var curve = GeometryConverter.ToRevitCurve(JsonCodec.GetObject(el, "curve"), _ctx, _shortCurveTol);

            var symbol = ResolveFamilySymbol(
                JsonCodec.GetString(el, "family_name"),
                JsonCodec.GetString(el, "type_name"),
                BuiltInCategory.OST_StructuralFraming,
                syncKey);

            if (!symbol.IsActive)
            {
                symbol.Activate();
                _doc.Regenerate();
            }

            if (existing?.Element is FamilyInstance existingBeam)
            {
                if (existingBeam.GetTypeId() != symbol.Id)
                    existingBeam.ChangeTypeId(symbol.Id);
                if (existingBeam.Location is LocationCurve lc)
                    lc.Curve = curve;
                return new BimApplyItemResult { Element = existingBeam, Action = "updated_in_place" };
            }

            var created = _doc.Create.NewFamilyInstance(curve, symbol, level, StructuralType.Beam);
            return new BimApplyItemResult { Element = created, Action = "created" };
        }

        private BimApplyItemResult UpsertOpening(Dictionary<string, object> el, TrackRecord existing)
        {
            var hostKey = JsonCodec.GetString(el, "host_sync_key", string.Empty);
            if (!_elementsBySyncKey.TryGetValue(hostKey, out var host))
                throw new InvalidOperationException($"Opening host_sync_key '{hostKey}' not found in document.");

            var loop = GeometryConverter.ToRevitCurveLoop(GeometryConverter.GetList(el, "boundary"), _ctx, _shortCurveTol);

            bool recreated = false;
            if (existing?.Element is Opening existingOpening)
            {
                _doc.Delete(existingOpening.Id);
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
                created = _doc.Create.NewOpening(hostWall, minPt, maxPt);
            }
            else
            {
                var curveArray = new CurveArray();
                foreach (var c in loop) curveArray.Append(c);
                created = _doc.Create.NewOpening(host, curveArray, true);
            }

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private BimApplyItemResult UpsertFamilyInstance(Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var symbol = ResolveFamilySymbol(
                JsonCodec.GetString(el, "family_name"),
                JsonCodec.GetString(el, "type_name"),
                null,
                syncKey);

            if (!symbol.IsActive)
            {
                symbol.Activate();
                _doc.Regenerate();
            }

            // Adaptive component path
            if (el.TryGetValue("adaptive_points", out var apObj) && apObj is IList<object> rawPts && rawPts.Count > 0)
            {
                FamilyInstance inst;
                string action;
                if (existing?.Element is FamilyInstance existingAdp)
                {
                    inst = existingAdp;
                    if (inst.GetTypeId() != symbol.Id)
                        inst.ChangeTypeId(symbol.Id);
                    action = "updated_in_place";
                }
                else
                {
                    inst = AdaptiveComponentInstanceUtils.CreateAdaptiveComponentInstance(_doc, symbol);
                    action = "created";
                }

                var ptIds = AdaptiveComponentInstanceUtils.GetInstancePlacementPointElementRefIds(inst);
                int count = Math.Min(ptIds.Count, rawPts.Count);
                for (int i = 0; i < count; i++)
                {
                    var refPt = _doc.GetElement(ptIds[i]) as ReferencePoint;
                    if (refPt != null)
                        refPt.Position = _ctx.ToRevitXyz(rawPts[i] as IList<object>);
                }

                return new BimApplyItemResult { Element = inst, Action = action };
            }

            // Standard point / hosted placement
            var loc = _ctx.ToRevitXyz(GeometryConverter.GetList(el, "location"));
            var levelName = JsonCodec.GetString(el, "level");
            Level level = !string.IsNullOrEmpty(levelName) ? ResolveLevel(levelName, syncKey) : null;
            var hostKey = JsonCodec.GetString(el, "host_sync_key");
            Element host = (!string.IsNullOrEmpty(hostKey) && _elementsBySyncKey.TryGetValue(hostKey, out var h)) ? h : null;
            double rotDeg = GetDouble(el, "rotation_deg", 0.0);
            XYZ desiredFacing = TryReadDirectionVector(el, "facing");
            XYZ desiredHand = TryReadDirectionVector(el, "hand");

            bool recreated = false;
            if (existing?.Element is FamilyInstance existingInst)
            {
                bool hostChanged =
                    (host != null && (existingInst.Host == null || existingInst.Host.Id != host.Id)) ||
                    (string.IsNullOrEmpty(hostKey) && existingInst.Host != null);

                if (!hostChanged)
                {
                    if (existingInst.GetTypeId() != symbol.Id)
                        existingInst.ChangeTypeId(symbol.Id);

                    if (level != null)
                    {
                        var lvlParam = existingInst.get_Parameter(BuiltInParameter.FAMILY_LEVEL_PARAM)
                            ?? existingInst.get_Parameter(BuiltInParameter.SCHEDULE_LEVEL_PARAM);
                        if (lvlParam != null && !lvlParam.IsReadOnly && existingInst.LevelId != level.Id)
                            lvlParam.Set(level.Id);
                    }

                    if (existingInst.Location is LocationPoint lp)
                    {
                        var delta = loc - lp.Point;
                        if (delta.GetLength() > 1e-6)
                            ElementTransformUtils.MoveElement(_doc, existingInst.Id, delta);

                        if (existingInst.Host == null)
                        {
                            double targetRad = rotDeg * Math.PI / 180.0;
                            double currentRad = (existingInst.Location as LocationPoint)?.Rotation ?? lp.Rotation;
                            double deltaRad = NormalizeAngleRad(targetRad - currentRad);
                            if (Math.Abs(deltaRad) > 1e-6)
                            {
                                var curPt = (existingInst.Location as LocationPoint)?.Point ?? loc;
                                var axis = Line.CreateBound(curPt, curPt + XYZ.BasisZ);
                                ElementTransformUtils.RotateElement(_doc, existingInst.Id, axis, deltaRad);
                            }
                        }
                    }

                    if (desiredFacing != null || desiredHand != null)
                        _doc.Regenerate();
                    ApplyFacingAndHand(existingInst, desiredFacing, desiredHand);
                    return new BimApplyItemResult { Element = existingInst, Action = "updated_in_place" };
                }

                _doc.Delete(existingInst.Id);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                _doc.Delete(existing.Element.Id);
                recreated = true;
            }

            FamilyInstance created;
            if (host != null && level != null)
                created = _doc.Create.NewFamilyInstance(loc, symbol, host, level, StructuralType.NonStructural);
            else if (host != null)
                created = _doc.Create.NewFamilyInstance(loc, symbol, host, StructuralType.NonStructural);
            else if (level != null)
                created = _doc.Create.NewFamilyInstance(loc, symbol, level, StructuralType.NonStructural);
            else
                created = _doc.Create.NewFamilyInstance(loc, symbol, StructuralType.NonStructural);

            if (host == null && Math.Abs(rotDeg) > 1e-6)
            {
                var axis = Line.CreateBound(loc, loc + XYZ.BasisZ);
                ElementTransformUtils.RotateElement(_doc, created.Id, axis, rotDeg * Math.PI / 180.0);
            }

            if (desiredFacing != null || desiredHand != null)
            {
                _doc.Regenerate();
                ApplyFacingAndHand(created, desiredFacing, desiredHand);
            }

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private BimApplyItemResult UpsertDirectShape(Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var catName = JsonCodec.GetString(el, "category", "OST_GenericModel");
            if (!Enum.TryParse<BuiltInCategory>(catName, true, out var bic))
                bic = BuiltInCategory.OST_GenericModel;

            var matId = ResolveMaterialId(JsonCodec.GetString(el, "material"), syncKey);
            var geom = GeometryConverter.BuildDirectShapeGeometry(_doc, el, _ctx, _baseDir, _warnings, out bool usedFallback, matId);
            var name = JsonCodec.GetString(el, "name") ?? JsonCodec.GetString(el, "sync_key", "BimpipeShape");

            DirectShape ds;
            string action;
            if (existing?.Element is DirectShape existingDs && existingDs.Category?.Id.Value == (long)bic)
            {
                ds = existingDs;
                ds.SetShape(geom);
                ds.Name = name;
                action = "updated_in_place";
            }
            else
            {
                bool recreated = false;
                if (existing?.Element != null)
                {
                    _doc.Delete(existing.Element.Id);
                    recreated = true;
                }
                ds = DirectShape.CreateElement(_doc, new ElementId(bic));
                ds.SetShape(geom);
                ds.Name = name;
                ds.ApplicationId = "archplusplus.bimpipe";
                ds.ApplicationDataId = syncKey;
                action = recreated ? "recreated" : "created";
            }

            return new BimApplyItemResult { Element = ds, Action = action, UsedMeshFallback = usedFallback };
        }

        private BimApplyItemResult UpsertToposolid(Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(JsonCodec.GetString(el, "level"), syncKey);
            var topoType = ResolveToposolidType(JsonCodec.GetString(el, "type_name"), syncKey);

            var outerLoop = GeometryConverter.ToRevitCurveLoop(GeometryConverter.GetList(el, "boundary"), _ctx, _shortCurveTol);
            var loops = new List<CurveLoop> { outerLoop };

            var points = new List<XYZ>();
            if (el.TryGetValue("points", out var ptsObj) && ptsObj is IList<object> rawPts)
            {
                foreach (var p in rawPts)
                {
                    if (p is IList<object> pArr && pArr.Count == 3)
                        points.Add(_ctx.ToRevitXyz(pArr));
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

                if (subDivs == null && _txContext != null && sketchId != null && sketchId != ElementId.InvalidElementId)
                {
                    bool sketchOk = _txContext.RunOutsideTransaction(() =>
                        TryUpdateSketchInPlace(_doc, sketchId, loops, syncKey, _warnings));

                    if (sketchOk)
                    {
                        var updatedTopo = _doc.GetElement(topoId) as Toposolid;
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
                                AddSketchWarning(_warnings, syncKey, $"Toposolid post-sketch update failed ({ex.Message}); falling back to recreate.");
                            }
                        }
                    }
                }

                if (_doc.GetElement(topoId) != null)
                    _doc.Delete(topoId);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                _doc.Delete(existing.Element.Id);
                recreated = true;
            }

            Toposolid created = points.Count > 0
                ? Toposolid.Create(_doc, loops, points, topoTypeId, levelId)
                : Toposolid.Create(_doc, loops, topoTypeId, levelId);

            if (subDivs != null)
            {
                _doc.Regenerate();
                foreach (var sd in subDivs)
                {
                    if (!(sd is IList<object> sdCurves) || sdCurves.Count == 0) continue;
                    try
                    {
                        var sdLoop = GeometryConverter.ToRevitCurveLoop(sdCurves, _ctx, _shortCurveTol);
                        created.CreateSubDivision(_doc, new List<CurveLoop> { sdLoop });
                    }
                    catch (Exception ex)
                    {
                        _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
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

        private BimApplyItemResult UpsertRoom(Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(JsonCodec.GetString(el, "level"), syncKey);
            var pt = ResolveSpatialLocation(el, "Room");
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
                            ElementTransformUtils.MoveElement(_doc, existingRoom.Id, delta);
                    }
                    if (!string.IsNullOrEmpty(name))
                        existingRoom.Name = name;
                    if (!string.IsNullOrEmpty(number))
                        existingRoom.Number = number;
                    return new BimApplyItemResult { Element = existingRoom, Action = "updated_in_place" };
                }

                _doc.Delete(existingRoom.Id);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                _doc.Delete(existing.Element.Id);
                recreated = true;
            }

            var created = _doc.Create.NewRoom(level, new UV(pt.X, pt.Y));
            if (created == null)
                throw new InvalidOperationException($"Revit returned null creating Room '{syncKey}' on level '{level.Name}'.");

            if (!string.IsNullOrEmpty(name))
                created.Name = name;
            if (!string.IsNullOrEmpty(number))
                created.Number = number;

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private BimApplyItemResult UpsertArea(Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(JsonCodec.GetString(el, "level"), syncKey);
            var pt = ResolveSpatialLocation(el, "Area");
            var name = JsonCodec.GetString(el, "name");
            var number = JsonCodec.GetString(el, "number");

            bool recreated = false;
            if (existing?.Element is Area existingArea)
            {
                if (existingArea.LevelId == level.Id)
                {
                    if (existingArea.Location is LocationPoint lp)
                    {
                        var delta = new XYZ(pt.X - lp.Point.X, pt.Y - lp.Point.Y, 0.0);
                        if (delta.GetLength() > 1e-6)
                            ElementTransformUtils.MoveElement(_doc, existingArea.Id, delta);
                    }
                    if (!string.IsNullOrEmpty(name))
                        existingArea.Name = name;
                    if (!string.IsNullOrEmpty(number))
                        existingArea.Number = number;
                    return new BimApplyItemResult { Element = existingArea, Action = "updated_in_place" };
                }

                _doc.Delete(existingArea.Id);
                recreated = true;
            }
            else if (existing?.Element != null)
            {
                _doc.Delete(existing.Element.Id);
                recreated = true;
            }

            var areaPlan = new FilteredElementCollector(_doc)
                .OfClass(typeof(ViewPlan))
                .Cast<ViewPlan>()
                .FirstOrDefault(v => !v.IsTemplate && v.ViewType == ViewType.AreaPlan && v.GenLevel != null && v.GenLevel.Id == level.Id);

            if (areaPlan == null)
            {
                throw new BimpipeException(
                    "MISSING_AREA_PLAN",
                    $"No AreaPlan view exists on level '{level.Name}' to place area '{syncKey}'.",
                    hint: $"Create an Area Plan view for level '{level.Name}' in Revit (Architecture -> Room & Area -> Area Plan) before applying kind='area' elements on this level.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "level",
                    context: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = level.Name
                    });
            }

            var created = _doc.Create.NewArea(areaPlan, new UV(pt.X, pt.Y));
            if (created == null)
                throw new InvalidOperationException($"Revit returned null creating Area '{syncKey}' on AreaPlan '{areaPlan.Name}'.");

            if (!string.IsNullOrEmpty(name))
                created.Name = name;
            if (!string.IsNullOrEmpty(number))
                created.Number = number;

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private sealed class BimpipeFamilyLoadOptions : IFamilyLoadOptions
        {
            public bool OnFamilyFound(bool familyInUse, out bool overwriteParameterValues)
            {
                overwriteParameterValues = true;
                return true;
            }

            public bool OnSharedFamilyFound(Family sharedFamily, bool familyInUse, out FamilySource source, out bool overwriteParameterValues)
            {
                source = FamilySource.Family;
                overwriteParameterValues = true;
                return true;
            }
        }

        private BimApplyItemResult UpsertComponentFamily(Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            string rawFamName = JsonCodec.GetString(el, "family_name") ?? JsonCodec.GetString(el, "name") ?? syncKey;
            string famName = SanitizeFamilyName(rawFamName);
            string catName = JsonCodec.GetString(el, "category", "OST_GenericModel");
            string customTemplate = JsonCodec.GetString(el, "template_path", string.Empty);

            string rftPath = ResolveFamilyTemplate(customTemplate, _doc.Application.VersionNumber);
            if (string.IsNullOrEmpty(rftPath) || !File.Exists(rftPath))
            {
                _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "component_family",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = "No Generic Model .rft family template found; falling back to DirectShape."
                });
                return UpsertDirectShape(el, existing);
            }

            string tempDir = Path.Combine(Path.GetTempPath(), "bimpipe_rfa_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(tempDir);
            string rfaPath = Path.Combine(tempDir, famName + ".rfa");
            bool usedFallback = false;

            try
            {
                var famDoc = _doc.Application.NewFamilyDocument(rftPath);
                try
                {
                    using (var ftx = new Transaction(famDoc, "bimpipe: build component family"))
                    {
                        ftx.Start();

                        if (Enum.TryParse<BuiltInCategory>(catName, true, out var bic) && bic != BuiltInCategory.OST_GenericModel)
                        {
                            try
                            {
                                var targetCat = famDoc.Settings.Categories.get_Item(bic);
                                if (targetCat != null && famDoc.OwnerFamily != null)
                                    famDoc.OwnerFamily.FamilyCategory = targetCat;
                            }
                            catch { }
                        }

                        var localCtx = _ctx.CreateLocalZeroOrigin();
                        string matName = JsonCodec.GetString(el, "material");
                        ElementId famMatId = ResolveOrCreateFamilyMaterial(famDoc, matName, syncKey);

                        var geomObjs = GeometryConverter.BuildDirectShapeGeometry(famDoc, el, localCtx, _baseDir, _warnings, out usedFallback, famMatId);

                        var nonSolids = new List<GeometryObject>();
                        foreach (var g in geomObjs)
                        {
                            if (g is Solid solid && solid.Volume > 1e-9)
                            {
                                var ffe = FreeFormElement.Create(famDoc, solid);
                                if (ffe != null && famMatId != null && famMatId != ElementId.InvalidElementId)
                                {
                                    var matParam = ffe.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
                                    if (matParam != null && !matParam.IsReadOnly)
                                        matParam.Set(famMatId);
                                }
                            }
                            else if (g != null)
                            {
                                nonSolids.Add(g);
                            }
                        }

                        if (nonSolids.Count > 0)
                        {
                            var ds = DirectShape.CreateElement(famDoc, new ElementId(BuiltInCategory.OST_GenericModel));
                            ds.SetShape(nonSolids);
                        }

                        ftx.Commit();
                    }

                    famDoc.SaveAs(rfaPath, new SaveAsOptions { OverwriteExistingFile = true });
                }
                finally
                {
                    try { famDoc.Close(false); } catch { }
                }

                Family loadedFamily = null;
                _doc.LoadFamily(rfaPath, new BimpipeFamilyLoadOptions(), out loadedFamily);
                if (loadedFamily == null)
                {
                    loadedFamily = new FilteredElementCollector(_doc)
                        .OfClass(typeof(Family))
                        .Cast<Family>()
                        .FirstOrDefault(f => string.Equals(f.Name, famName, StringComparison.OrdinalIgnoreCase));
                }

                if (loadedFamily == null)
                    throw new InvalidOperationException($"Failed loading generated component family '{famName}' from '{rfaPath}'.");

                var symId = loadedFamily.GetFamilySymbolIds().FirstOrDefault();
                var symbol = symId != null ? _doc.GetElement(symId) as FamilySymbol : null;
                if (symbol == null)
                    throw new InvalidOperationException($"Generated family '{famName}' contains no FamilySymbol.");

                if (!symbol.IsActive)
                {
                    symbol.Activate();
                    _doc.Regenerate();
                }

                XYZ loc = _ctx.OriginFeet;
                if (el.TryGetValue("location", out var locObj) && locObj is IList<object> locArr && locArr.Count == 3)
                    loc = _ctx.ToRevitXyz(locArr);

                var levelName = JsonCodec.GetString(el, "level");
                Level level = !string.IsNullOrEmpty(levelName) ? ResolveLevel(levelName, syncKey) : null;
                double rotDeg = GetDouble(el, "rotation_deg", 0.0);

                bool recreated = false;
                if (existing?.Element != null)
                {
                    _doc.Delete(existing.Element.Id);
                    recreated = true;
                }

                FamilyInstance created = level != null
                    ? _doc.Create.NewFamilyInstance(loc, symbol, level, StructuralType.NonStructural)
                    : _doc.Create.NewFamilyInstance(loc, symbol, StructuralType.NonStructural);

                if (Math.Abs(rotDeg) > 1e-6)
                {
                    var axis = Line.CreateBound(loc, loc + XYZ.BasisZ);
                    ElementTransformUtils.RotateElement(_doc, created.Id, axis, rotDeg * Math.PI / 180.0);
                }

                return new BimApplyItemResult
                {
                    Element = created,
                    Action = recreated ? "recreated" : "created",
                    UsedMeshFallback = usedFallback
                };
            }
            finally
            {
                try { Directory.Delete(tempDir, recursive: true); } catch { }
            }
        }

        private static string ResolveFamilyTemplate(string customPath, string revitVersion)
        {
            if (!string.IsNullOrWhiteSpace(customPath) && File.Exists(customPath))
                return customPath;

            var ver = string.IsNullOrWhiteSpace(revitVersion) ? "2024" : revitVersion.Trim();
            var candidates = new[]
            {
                $@"C:\ProgramData\Autodesk\RVT {ver}\Family Templates\English\Metric Generic Model.rft",
                $@"C:\ProgramData\Autodesk\RVT {ver}\Family Templates\Russian\Метрическая система, типовая модель.rft",
                $@"C:\ProgramData\Autodesk\RVT {ver}\Family Templates\English-Imperial\Generic Model.rft"
            };
            foreach (var c in candidates)
            {
                if (File.Exists(c)) return c;
            }

            var root = $@"C:\ProgramData\Autodesk\RVT {ver}\Family Templates";
            if (Directory.Exists(root))
            {
                var found = Directory.GetFiles(root, "*Generic Model.rft", SearchOption.AllDirectories).FirstOrDefault()
                    ?? Directory.GetFiles(root, "*типовая модель.rft", SearchOption.AllDirectories).FirstOrDefault();
                if (!string.IsNullOrEmpty(found)) return found;
            }
            return null;
        }

        private static string SanitizeFamilyName(string raw)
        {
            if (string.IsNullOrWhiteSpace(raw)) return "Bimpipe_Component";
            var chars = raw.Select(c => (char.IsLetterOrDigit(c) || c == '_' || c == '-' || c == ' ') ? c : '_').ToArray();
            var s = new string(chars).Trim('_', ' ');
            return string.IsNullOrEmpty(s) ? "Bimpipe_Component" : (s.Length > 64 ? s.Substring(0, 64) : s);
        }

        internal void ApplyParametersAndAnnotations(
            Element elem,
            Dictionary<string, object> el,
            bool applyAnnotations,
            bool applyColors)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);

            if (el.TryGetValue("revit", out var revitObj) && revitObj is Dictionary<string, object> revitMap)
            {
                var worksetName = JsonCodec.GetString(revitMap, "workset");
                if (!string.IsNullOrWhiteSpace(worksetName))
                {
                    if (_doc.IsWorkshared)
                    {
                        if (_worksetsByName.TryGetValue(worksetName.Trim(), out var ws))
                        {
                            var wsParam = elem.get_Parameter(BuiltInParameter.ELEM_PARTITION_PARAM);
                            if (wsParam != null && !wsParam.IsReadOnly)
                            {
                                try { wsParam.Set(ws.Id.IntegerValue); }
                                catch (Exception ex)
                                {
                                    _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["source"] = "workset_applier",
                                        ["severity"] = "warning",
                                        ["sync_key"] = syncKey,
                                        ["message"] = $"Failed setting workset '{worksetName}': {ex.Message}"
                                    });
                                }
                            }
                        }
                        else
                        {
                            _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "workset_applier",
                                ["severity"] = "warning",
                                ["sync_key"] = syncKey,
                                ["message"] = $"User workset '{worksetName}' not found in workshared document."
                            });
                        }
                    }
                    else
                    {
                        _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "workset_applier",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["message"] = $"Workset '{worksetName}' requested, but document is not workshared."
                        });
                    }
                }

                var phaseName = JsonCodec.GetString(revitMap, "phase");
                if (!string.IsNullOrWhiteSpace(phaseName))
                {
                    if (_phasesByName.TryGetValue(phaseName.Trim(), out var phase))
                    {
                        var phParam = elem.get_Parameter(BuiltInParameter.PHASE_CREATED);
                        if (phParam != null && !phParam.IsReadOnly)
                        {
                            try { phParam.Set(phase.Id); }
                            catch (Exception ex)
                            {
                                _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["source"] = "phase_applier",
                                    ["severity"] = "warning",
                                    ["sync_key"] = syncKey,
                                    ["message"] = $"Failed setting phase '{phaseName}': {ex.Message}"
                                });
                            }
                        }
                    }
                    else
                    {
                        _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "phase_applier",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["message"] = $"Phase '{phaseName}' not found in document."
                        });
                    }
                }
            }

            if (el.TryGetValue("type_parameters", out var tpObj) && tpObj is Dictionary<string, object> typeParamMap && typeParamMap.Count > 0)
            {
                var typeId = elem.GetTypeId();
                var typeElem = (typeId != null && typeId != ElementId.InvalidElementId) ? _doc.GetElement(typeId) : null;
                if (typeElem != null)
                {
                    foreach (var kv in typeParamMap)
                        TrySetParameter(typeElem, kv.Key, kv.Value, syncKey);
                }
                else
                {
                    _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "parameter_applier",
                        ["severity"] = "warning",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Element {elem.Id.Value} has no ElementType; skipped type_parameters."
                    });
                }
            }

            if (el.TryGetValue("parameters", out var pObj) && pObj is Dictionary<string, object> paramMap)
            {
                foreach (var kv in paramMap)
                    TrySetParameter(elem, kv.Key, kv.Value, syncKey);
            }

            if ((applyAnnotations || applyColors) && el.TryGetValue("annotations", out var aObj) && aObj is IList<object> annList)
            {
                foreach (var item in annList)
                {
                    if (!(item is Dictionary<string, object> ann)) continue;

                    if (applyAnnotations && ann.TryGetValue("write_parameters", out var wpObj) && wpObj is Dictionary<string, object> wpMap)
                    {
                        foreach (var kv in wpMap)
                            TrySetParameter(elem, kv.Key, kv.Value, syncKey);
                    }

                    if (applyColors && _doc.ActiveView != null && ann.TryGetValue("color_rgb", out var cObj) && cObj is IList<object> rgb && rgb.Count == 3)
                    {
                        try
                        {
                            var color = new Color(
                                Convert.ToByte(rgb[0]),
                                Convert.ToByte(rgb[1]),
                                Convert.ToByte(rgb[2]));
                            var ogs = new OverrideGraphicSettings();
                            ogs.SetProjectionLineColor(color);
                            ogs.SetSurfaceForegroundPatternColor(color);
                            _doc.ActiveView.SetElementOverrides(elem.Id, ogs);
                        }
                        catch
                        {
                            // View may not support graphic overrides (e.g. schedule/sheet).
                        }
                    }
                }
            }
        }

        private void TrySetParameter(Element elem, string name, object value, string syncKey)
        {
            if (value == null) return;
            var param = elem.LookupParameter(name);
            if (param == null)
            {
                // BuiltIn fallback for common English keys on Russian Revit UI templates
                if (name.Equals("Mark", StringComparison.OrdinalIgnoreCase))
                    param = elem.get_Parameter(BuiltInParameter.ALL_MODEL_MARK);
                else if (name.Equals("Comments", StringComparison.OrdinalIgnoreCase))
                    param = elem.get_Parameter(BuiltInParameter.ALL_MODEL_INSTANCE_COMMENTS);
                else if (name.Equals("Type Mark", StringComparison.OrdinalIgnoreCase))
                    param = elem.get_Parameter(BuiltInParameter.ALL_MODEL_TYPE_MARK);
                else if (name.Equals("Type Comments", StringComparison.OrdinalIgnoreCase))
                    param = elem.get_Parameter(BuiltInParameter.ALL_MODEL_TYPE_COMMENTS);
            }

            if (param == null || param.IsReadOnly)
            {
                _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "parameter_applier",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Parameter '{name}' not found or read-only on element {elem.Id.Value}."
                });
                return;
            }

            try
            {
                switch (param.StorageType)
                {
                    case StorageType.String:
                        param.Set(Convert.ToString(value) ?? string.Empty);
                        break;
                    case StorageType.Integer:
                        param.Set(value is bool bv ? (bv ? 1 : 0) : Convert.ToInt32(value));
                        break;
                    case StorageType.Double:
                        if (value is Dictionary<string, object> unitVal && unitVal.TryGetValue("value", out var rawV))
                        {
                            double num = Convert.ToDouble(rawV);
                            var unit = (JsonCodec.GetString(unitVal, "unit", string.Empty) ?? string.Empty).ToLowerInvariant();
                            if (unit == "mm") num = UnitUtils.ConvertToInternalUnits(num, UnitTypeId.Millimeters);
                            else if (unit == "m") num = UnitUtils.ConvertToInternalUnits(num, UnitTypeId.Meters);
                            else if (unit == "deg") num = num * Math.PI / 180.0;
                            param.Set(num);
                        }
                        else
                        {
                            param.Set(Convert.ToDouble(value));
                        }
                        break;
                    case StorageType.ElementId:
                        param.Set(new ElementId(Convert.ToInt64(value)));
                        break;
                }
            }
            catch (Exception ex)
            {
                _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "parameter_applier",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Failed setting parameter '{name}': {ex.Message}"
                });
            }
        }

        private IList<CurveLoop> BuildLoopsWithOpenings(Dictionary<string, object> el)
        {
            var loops = new List<CurveLoop>
            {
                GeometryConverter.ToRevitCurveLoop(GeometryConverter.GetList(el, "boundary"), _ctx, _shortCurveTol)
            };

            if (el.TryGetValue("openings", out var opObj) && opObj is IList<object> openings)
            {
                foreach (var op in openings)
                {
                    if (op is IList<object> opLoop)
                        loops.Add(GeometryConverter.ToRevitCurveLoop(opLoop, _ctx, _shortCurveTol));
                }
            }
            return loops;
        }

        private Level ResolveLevel(string nameOrKey, string syncKey)
        {
            if (!string.IsNullOrEmpty(nameOrKey))
            {
                if (_levelsBySyncKey.TryGetValue(nameOrKey, out var byKey)) return byKey;
                if (_levelsByName.TryGetValue(nameOrKey, out var byName)) return byName;
            }
            if (_fallbackTypes && _levelsByName.Count > 0)
            {
                var fb = _levelsByName.Values.OrderBy(l => l.Elevation).First();
                AddFallbackWarning(syncKey, "Level", nameOrKey, fb.Name);
                return fb;
            }
            var availLvls = _levelsByName.Keys.OrderBy(x => x, StringComparer.OrdinalIgnoreCase).Take(15).Cast<object>().ToList();
            throw new BimpipeException(
                "MISSING_LEVEL",
                $"Level '{nameOrKey}' not found in document.",
                hint: "Use an existing level name from context.available, define this level earlier in IR elements[], or pass --fallback-types.",
                retryable: false,
                syncKey: syncKey,
                field: "level",
                context: new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["requested"] = nameOrKey ?? string.Empty,
                    ["available"] = availLvls
                });
        }

        private WallType ResolveWallType(string typeName, string syncKey, bool preferCurtain = false)
        {
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = _wallTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            WallType fallback = preferCurtain
                ? (_wallTypes.FirstOrDefault(t => t.Kind == WallKind.Curtain) ?? _wallTypes.FirstOrDefault(t => t.Kind == WallKind.Basic))
                : (_wallTypes.FirstOrDefault(t => t.Kind == WallKind.Basic) ?? _wallTypes.FirstOrDefault());

            if ((_fallbackTypes || string.IsNullOrEmpty(typeName)) && fallback != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(syncKey, "WallType", typeName, fallback.Name);
                return fallback;
            }
            throw MissingTypeEx("WallType", typeName, syncKey, _wallTypes.Select(t => t.Name));
        }

        private ToposolidType ResolveToposolidType(string typeName, string syncKey)
        {
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = _toposolidTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = _toposolidTypes.FirstOrDefault();
            if ((_fallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(syncKey, "ToposolidType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("ToposolidType", typeName, syncKey, _toposolidTypes.Select(t => t.Name));
        }

        private FloorType ResolveFloorType(string typeName, string syncKey)
        {
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = _floorTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = _floorTypes.FirstOrDefault();
            if ((_fallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(syncKey, "FloorType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("FloorType", typeName, syncKey, _floorTypes.Select(t => t.Name));
        }

        private CeilingType ResolveCeilingType(string typeName, string syncKey)
        {
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = _ceilingTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = _ceilingTypes.FirstOrDefault();
            if ((_fallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(syncKey, "CeilingType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("CeilingType", typeName, syncKey, _ceilingTypes.Select(t => t.Name));
        }

        private RoofType ResolveRoofType(string typeName, string syncKey)
        {
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = _roofTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = _roofTypes.FirstOrDefault();
            if ((_fallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(syncKey, "RoofType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("RoofType", typeName, syncKey, _roofTypes.Select(t => t.Name));
        }

        private FamilySymbol ResolveFamilySymbol(
            string familyName,
            string typeName,
            BuiltInCategory? preferredCategory,
            string syncKey,
            BuiltInCategory? altCategory = null)
        {
            IEnumerable<FamilySymbol> candidates = _familySymbols;
            if (preferredCategory.HasValue)
            {
                var catMatches = _familySymbols.Where(s =>
                    s.Category != null &&
                    (s.Category.Id.Value == (long)preferredCategory.Value ||
                     (altCategory.HasValue && s.Category.Id.Value == (long)altCategory.Value))).ToList();
                if (catMatches.Count > 0)
                    candidates = catMatches;
            }

            if (!string.IsNullOrEmpty(familyName) && !string.IsNullOrEmpty(typeName))
            {
                var exact = candidates.FirstOrDefault(s =>
                    string.Equals(s.FamilyName, familyName, StringComparison.OrdinalIgnoreCase) &&
                    string.Equals(s.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }

            if (!string.IsNullOrEmpty(typeName))
            {
                var byType = candidates.FirstOrDefault(s => string.Equals(s.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (byType != null) return byType;
            }

            if (!string.IsNullOrEmpty(familyName))
            {
                var byFam = candidates.FirstOrDefault(s => string.Equals(s.FamilyName, familyName, StringComparison.OrdinalIgnoreCase));
                if (byFam != null) return byFam;
            }

            var fb = candidates.FirstOrDefault();
            if (_fallbackTypes && fb != null)
            {
                AddFallbackWarning(syncKey, "FamilySymbol", $"{familyName}:{typeName}", $"{fb.FamilyName}:{fb.Name}");
                return fb;
            }

            throw MissingTypeEx(
                "FamilySymbol",
                $"{familyName}:{typeName}",
                syncKey,
                candidates.Select(s => $"{s.FamilyName}:{s.Name}"));
        }

        private static BimpipeException MissingTypeEx(string typeKind, string requested, string syncKey, IEnumerable<string> available)
        {
            var sample = available
                .Where(n => !string.IsNullOrWhiteSpace(n))
                .Distinct(StringComparer.OrdinalIgnoreCase)
                .OrderBy(n => n, StringComparer.OrdinalIgnoreCase)
                .Take(15)
                .Cast<object>()
                .ToList();

            return new BimpipeException(
                "MISSING_TYPE",
                $"{typeKind} '{requested}' not found in document.",
                hint: $"Pick an exact {typeKind} from context.available (or 'bimpipe pull --catalog'), or re-run with --fallback-types.",
                retryable: false,
                syncKey: syncKey,
                field: "type_name",
                context: new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type_kind"] = typeKind,
                    ["requested"] = requested ?? string.Empty,
                    ["available"] = sample
                });
        }

        private void AddFallbackWarning(string syncKey, string kind, string requested, string chosen)
        {
            _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "type_resolver",
                ["severity"] = "warning",
                ["sync_key"] = syncKey,
                ["message"] = $"{kind} '{requested}' not found; fell back to '{chosen}'."
            });
        }

        private static bool CurvesMatch(Curve a, Curve b)
        {
            if (a == null || b == null) return false;
            double tol = 1e-4;
            return a.GetEndPoint(0).DistanceTo(b.GetEndPoint(0)) < tol
                && a.GetEndPoint(1).DistanceTo(b.GetEndPoint(1)) < tol
                && a.Evaluate(0.5, true).DistanceTo(b.Evaluate(0.5, true)) < tol;
        }

        private ElementId ResolveMaterialId(string matName, string syncKey)
        {
            if (string.IsNullOrWhiteSpace(matName))
                return ElementId.InvalidElementId;

            if (_materialsByName.TryGetValue(matName.Trim(), out var mat))
                return mat.Id;

            _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "material_resolver",
                ["severity"] = "warning",
                ["sync_key"] = syncKey,
                ["message"] = $"Material '{matName}' not found in document; using default material."
            });
            return ElementId.InvalidElementId;
        }

        private ElementId ResolveOrCreateFamilyMaterial(Document famDoc, string matName, string syncKey)
        {
            if (famDoc == null || string.IsNullOrWhiteSpace(matName))
                return ElementId.InvalidElementId;

            string trimmed = matName.Trim();
            var existing = new FilteredElementCollector(famDoc)
                .OfClass(typeof(Material))
                .Cast<Material>()
                .FirstOrDefault(m => string.Equals(m.Name, trimmed, StringComparison.OrdinalIgnoreCase));
            if (existing != null)
                return existing.Id;

            try
            {
                var createdId = Material.Create(famDoc, trimmed);
                if (createdId != null && createdId != ElementId.InvalidElementId &&
                    _materialsByName.TryGetValue(trimmed, out var hostMat))
                {
                    var famMat = famDoc.GetElement(createdId) as Material;
                    if (famMat != null)
                    {
                        try
                        {
                            if (hostMat.Color != null && hostMat.Color.IsValid)
                                famMat.Color = hostMat.Color;
                            famMat.Transparency = hostMat.Transparency;
                        }
                        catch { }
                    }
                }
                return createdId ?? ElementId.InvalidElementId;
            }
            catch (Exception ex)
            {
                _warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "material_resolver",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Failed creating material '{trimmed}' in family document: {ex.Message}"
                });
                return ElementId.InvalidElementId;
            }
        }

        private XYZ TryReadDirectionVector(Dictionary<string, object> dict, string key)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || !(val is IList<object> list) || list.Count != 3)
                return null;
            try
            {
                var vec = _ctx.ToRevitVector(list);
                return vec.GetLength() > 1e-6 ? vec : null;
            }
            catch
            {
                return null;
            }
        }

        private static void ApplyFacingAndHand(FamilyInstance inst, XYZ desiredFacing, XYZ desiredHand)
        {
            if (inst == null) return;

            if (desiredFacing != null && inst.CanFlipFacing)
            {
                try
                {
                    var curFacing = inst.FacingOrientation;
                    if (curFacing != null && curFacing.GetLength() > 1e-6 && curFacing.DotProduct(desiredFacing) < 0.0)
                        inst.flipFacing();
                }
                catch { }
            }

            if (desiredHand != null && inst.CanFlipHand)
            {
                try
                {
                    var curHand = inst.HandOrientation;
                    if (curHand != null && curHand.GetLength() > 1e-6 && curHand.DotProduct(desiredHand) < 0.0)
                        inst.flipHand();
                }
                catch { }
            }
        }

        private XYZ ResolveSpatialLocation(Dictionary<string, object> el, string kindLabel)
        {
            if (el.TryGetValue("location", out var locObj) && locObj is IList<object> locList && locList.Count == 3)
                return _ctx.ToRevitXyz(locList);

            if (el.TryGetValue("boundary", out var bndObj) && bndObj is IList<object> rawBoundary && rawBoundary.Count > 0)
            {
                var loop = GeometryConverter.ToRevitCurveLoop(rawBoundary, _ctx, _shortCurveTol);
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

        private static double? TryGetOptionalDouble(Dictionary<string, object> dict, string key)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || val == null)
                return null;
            try { return Convert.ToDouble(val); }
            catch { return null; }
        }

        private static double NormalizeAngleRad(double rad)
        {
            double twoPi = 2.0 * Math.PI;
            double a = rad % twoPi;
            if (a > Math.PI) a -= twoPi;
            if (a <= -Math.PI) a += twoPi;
            return a;
        }

        private static double GetDouble(Dictionary<string, object> dict, string key, double fallback)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || val == null)
                return fallback;
            try { return Convert.ToDouble(val); }
            catch { return fallback; }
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
