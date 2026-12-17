using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Autodesk.Revit.DB;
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

        public BimBuilder(
            Document doc,
            CoordContext ctx,
            bool fallbackTypes,
            string baseDir,
            Dictionary<string, TrackRecord> existingTracked,
            List<Dictionary<string, object>> warnings)
        {
            _doc = doc;
            _ctx = ctx;
            _fallbackTypes = fallbackTypes;
            _baseDir = baseDir;
            _warnings = warnings;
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
            double elevFt = _ctx.ToFeet(Convert.ToDouble(el["elevation"])) + _ctx.OriginFeet.Z;
            string name = JsonCodec.GetString(el, "name");

            if (existing?.Element is Level existingLvl)
            {
                existingLvl.Elevation = elevFt;
                if (!string.IsNullOrEmpty(name) && existingLvl.Name != name)
                    existingLvl.Name = name;
                return new BimApplyItemResult { Element = existingLvl, Action = "updated_in_place" };
            }

            // Adopt an untracked template level if its name matches exactly
            if (!string.IsNullOrEmpty(name) && _levelsByName.TryGetValue(name, out var namedLvl) && ElementTracker.TryRead(namedLvl) == null)
            {
                namedLvl.Elevation = elevFt;
                return new BimApplyItemResult { Element = namedLvl, Action = "updated_in_place" };
            }

            var created = Level.Create(_doc, elevFt);
            if (!string.IsNullOrEmpty(name))
                created.Name = name;
            return new BimApplyItemResult { Element = created, Action = "created" };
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

            bool recreated = false;
            if (existing?.Element is Floor existingFloor)
            {
                _doc.Delete(existingFloor.Id);
                recreated = true;
            }

            var created = Floor.Create(_doc, loops, floorType.Id, level.Id);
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

            bool recreated = false;
            if (existing?.Element is Ceiling existingCeiling)
            {
                _doc.Delete(existingCeiling.Id);
                recreated = true;
            }

            var created = Ceiling.Create(_doc, loops, ceilingType.Id, level.Id);
            created.get_Parameter(BuiltInParameter.CEILING_HEIGHTABOVELEVEL_PARAM)?.Set(offsetFt);

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
        }

        private BimApplyItemResult UpsertRoof(Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(JsonCodec.GetString(el, "level"), syncKey);
            var roofType = ResolveRoofType(JsonCodec.GetString(el, "type_name"), syncKey);
            double offsetFt = _ctx.ToFeet(GetDouble(el, "offset", 0.0));

            var loops = BuildLoopsWithOpenings(el);
            var curveArray = new CurveArray();
            foreach (var c in loops[0])
                curveArray.Append(c);

            bool recreated = false;
            if (existing?.Element is FootPrintRoof existingRoof)
            {
                _doc.Delete(existingRoof.Id);
                recreated = true;
            }

            ModelCurveArray mapping = new ModelCurveArray();
            var created = _doc.Create.NewFootPrintRoof(curveArray, level, roofType, out mapping);
            created.get_Parameter(BuiltInParameter.ROOF_LEVEL_OFFSET_PARAM)?.Set(offsetFt);

            return new BimApplyItemResult { Element = created, Action = recreated ? "recreated" : "created" };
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

            var symbol = ResolveFamilySymbol(
                JsonCodec.GetString(el, "family_name"),
                JsonCodec.GetString(el, "type_name"),
                structural ? BuiltInCategory.OST_StructuralColumns : BuiltInCategory.OST_Columns,
                syncKey,
                altCategory: structural ? BuiltInCategory.OST_Columns : BuiltInCategory.OST_StructuralColumns);

            if (!symbol.IsActive)
            {
                symbol.Activate();
                _doc.Regenerate();
            }

            FamilyInstance col;
            string action;

            if (existing?.Element is FamilyInstance existingCol)
            {
                col = existingCol;
                if (col.GetTypeId() != symbol.Id)
                    col.ChangeTypeId(symbol.Id);

                if (col.Location is LocationPoint lp)
                {
                    var delta = basePt - lp.Point;
                    if (delta.GetLength() > 1e-6)
                        ElementTransformUtils.MoveElement(_doc, col.Id, delta);
                }
                action = "updated_in_place";
            }
            else
            {
                col = _doc.Create.NewFamilyInstance(
                    basePt,
                    symbol,
                    level,
                    structural ? StructuralType.Column : StructuralType.NonStructural);

                if (Math.Abs(rotDeg) > 1e-6)
                {
                    var axis = Line.CreateBound(basePt, basePt + XYZ.BasisZ);
                    ElementTransformUtils.RotateElement(_doc, col.Id, axis, rotDeg * Math.PI / 180.0);
                }
                action = "created";
            }

            if (topLevel != null)
            {
                col.get_Parameter(BuiltInParameter.FAMILY_TOP_LEVEL_PARAM)?.Set(topLevel.Id);
                col.get_Parameter(BuiltInParameter.FAMILY_TOP_LEVEL_OFFSET_PARAM)?.Set(0.0);
            }

            return new BimApplyItemResult { Element = col, Action = action };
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

            if (existing?.Element is FamilyInstance existingInst)
            {
                if (existingInst.GetTypeId() != symbol.Id)
                    existingInst.ChangeTypeId(symbol.Id);
                if (existingInst.Location is LocationPoint lp)
                {
                    var delta = loc - lp.Point;
                    if (delta.GetLength() > 1e-6)
                        ElementTransformUtils.MoveElement(_doc, existingInst.Id, delta);
                }
                return new BimApplyItemResult { Element = existingInst, Action = "updated_in_place" };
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

            if (Math.Abs(rotDeg) > 1e-6)
            {
                var axis = Line.CreateBound(loc, loc + XYZ.BasisZ);
                ElementTransformUtils.RotateElement(_doc, created.Id, axis, rotDeg * Math.PI / 180.0);
            }

            return new BimApplyItemResult { Element = created, Action = "created" };
        }

        private BimApplyItemResult UpsertDirectShape(Dictionary<string, object> el, TrackRecord existing)
        {
            var catName = JsonCodec.GetString(el, "category", "OST_GenericModel");
            if (!Enum.TryParse<BuiltInCategory>(catName, true, out var bic))
                bic = BuiltInCategory.OST_GenericModel;

            var geom = GeometryConverter.BuildDirectShapeGeometry(_doc, el, _ctx, _baseDir, _warnings, out bool usedFallback);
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
                ds.ApplicationDataId = JsonCodec.GetString(el, "sync_key", string.Empty);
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

            bool recreated = false;
            if (existing?.Element is Toposolid oldTopo)
            {
                _doc.Delete(oldTopo.Id);
                recreated = true;
            }

            Toposolid created = points.Count > 0
                ? Toposolid.Create(_doc, loops, points, topoType.Id, level.Id)
                : Toposolid.Create(_doc, loops, topoType.Id, level.Id);

            if (el.TryGetValue("sub_divisions", out var sdObj) && sdObj is IList<object> subDivs && subDivs.Count > 0)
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
                        var geomObjs = GeometryConverter.BuildDirectShapeGeometry(famDoc, el, localCtx, _baseDir, _warnings, out usedFallback);

                        var nonSolids = new List<GeometryObject>();
                        foreach (var g in geomObjs)
                        {
                            if (g is Solid solid && solid.Volume > 1e-9)
                            {
                                FreeFormElement.Create(famDoc, solid);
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
