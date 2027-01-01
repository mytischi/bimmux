using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    internal static partial class BimBuilder
    {
        // ------------------------------------------------------------------
        // A door or window that fills a cell
        // ------------------------------------------------------------------

        private static BimApplyItemResult UpsertCurtainInsert(
            BimBuildContext b,
            Dictionary<string, object> el,
            TrackRecord existing,
            FamilySymbol symbol,
            Element host,
            XYZ facing,
            XYZ hand,
            string syncKey)
        {
            var f = host is Wall wall ? ReadCurtainFrame(wall) : null;
            if (f == null)
                throw CurtainEx("CURTAIN_HOST_REQUIRED", $"'{syncKey}' has a 'cell', so host_sync_key must name a curtain wall.", syncKey);
            if (!TryReadCell(JsonCodec.GetObject(el, "cell"), out int column, out int row))
                throw CurtainEx("CURTAIN_CELL_NOT_FOUND", $"'{syncKey}': cell needs whole numbers column and row, from 0.", syncKey);
            // Curtain wall doors report the plain level-based placement; ones built for ordinary walls report a host.
            if (symbol.Family?.FamilyPlacementType == FamilyPlacementType.OneLevelBasedHosted)
            {
                throw CurtainEx(
                    "CURTAIN_FAMILY_REQUIRED",
                    $"'{syncKey}': family '{symbol.FamilyName}' cannot fill a curtain wall cell. It is made for ordinary walls.",
                    syncKey,
                    hint: "Give its family_definition \"hosting\": \"curtain_panel\" (and its own key if the same door is also used in ordinary walls).");
            }

            var cell = RequireCell(f, column, row, syncKey);
            var tracked = existing?.Element;
            // Two doors that trade cells: the first one has already taken this element over.
            if (tracked != null && (!tracked.IsValidObject ||
                (ElementTracker.TryRead(tracked) is TrackRecord now && now.SyncKey != syncKey)))
                tracked = null;
            bool sameElement = tracked != null && tracked.Id == cell.Filling.Id;
            if (tracked != null && !sameElement)
            {
                var oldHost = (tracked as FamilyInstance)?.Host as Wall;
                if (RemoveCurtainInsertOrDelete(b.Doc, tracked) && oldHost != null && oldHost.IsValidObject)
                    b.CurtainWallsNeedingPartParamRefresh.Add(oldHost.Id.Value);
            }

            var placed = SetCellFilling(b.Doc, f, cell.Filling, symbol.Id) as FamilyInstance;
            b.Doc.Regenerate();
            if (placed == null || placed.GetTypeId() != symbol.Id)
                throw CurtainEx("CURTAIN_CELL_NOT_FILLED", $"'{syncKey}': Revit did not put '{symbol.FamilyName}: {symbol.Name}' into cell {column}/{row}.", syncKey);

            ApplyFacingAndHand(placed, facing, hand);
            if ((facing != null && !placed.CanFlipFacing && placed.FacingOrientation.DotProduct(facing) < 0) ||
                (hand != null && !placed.CanFlipHand && placed.HandOrientation.DotProduct(hand) < 0))
            {
                AddCurtainWarning(b, "CURTAIN_INSERT_NOT_FLIPPED", syncKey, $"Family '{symbol.FamilyName}' has no flip controls, so the hinge side or swing direction from the IR was not applied.");
            }
            WarnIfInsertDoesNotFillCell(b, placed, symbol, syncKey);

            string action = sameElement ? "updated_in_place" : tracked != null ? "recreated" : "created";
            return new BimApplyItemResult { Element = placed, Action = action };
        }

        /// <summary>The family is built for one clear size; any other cell would leave gaps or overlaps at the mullions.</summary>
        private static void WarnIfInsertDoesNotFillCell(BimBuildContext b, FamilyInstance inst, FamilySymbol symbol, string syncKey)
        {
            foreach (var (bip, name) in new[]
            {
                (BuiltInParameter.CURTAIN_WALL_PANELS_WIDTH, "Width"),
                (BuiltInParameter.CURTAIN_WALL_PANELS_HEIGHT, "Height")
            })
            {
                double? clear = inst.get_Parameter(bip)?.AsDouble();
                double? own = symbol.GetParameters(name).FirstOrDefault(p => p.StorageType == StorageType.Double)?.AsDouble();
                if (clear > 1e-6 && own > 1e-6 && Math.Abs(clear.Value - own.Value) * 304.8 > CurtainGridTolMm)
                {
                    AddCurtainWarning(b, "CURTAIN_INSERT_SIZE_MISMATCH", syncKey,
                        $"'{symbol.FamilyName}: {symbol.Name}' has {name} {own.Value * 304.8:F1} mm, but the clear cell is {clear.Value * 304.8:F1} mm.");
                }
            }
        }

        /// <summary>
        /// Takes a curtain wall door or window out of the model. Its cell gets the wall type's panel back:
        /// deleting the element outright would leave a hole in the wall.
        /// Returns true when the cell was refilled and the element (same id, now a plain panel) must be untracked.
        /// </summary>
        internal static bool RemoveCurtainInsertOrDelete(Document doc, Element e)
        {
            if (e is FamilyInstance fi && fi.IsValidObject && IsCurtainInsert(fi) && fi.Host is Wall w && w.CurtainGrid != null &&
                w.CurtainGrid.GetPanelIds().Contains(fi.Id))
            {
                var typical = w.WallType.get_Parameter(BuiltInParameter.AUTO_PANEL_WALL)?.AsElementId() ?? ElementId.InvalidElementId;
                if (typical == ElementId.InvalidElementId)
                {
                    typical = FindSystemPanelType(doc)?.Id ?? ElementId.InvalidElementId;
                }
                var f = ReadCurtainFrame(w);
                if (typical != ElementId.InvalidElementId && f != null)
                {
                    var panel = SetCellFilling(doc, f, fi, typical);
                    ElementTracker.Clear(panel);
                    return true;
                }
            }
            if (e != null && e.IsValidObject)
                doc.Delete(e.Id);
            return false;
        }

        // ------------------------------------------------------------------
        // Pull
        // ------------------------------------------------------------------

        /// <summary>
        /// Grid, per-segment mullion overrides, removed mullions, removed interior grid segments,
        /// per-cell panel overrides (including Empty panels), per-node mullion joins, and uniform
        /// mullion/panel parameters of a pulled curtain wall; null for non-curtain walls.
        /// </summary>
        internal static Dictionary<string, object> ReadCurtainForPull(
            Wall wall,
            CoordContext ctx,
            IList<string> extraParams = null,
            string wallSyncKey = null)
        {
            var f = ReadCurtainFrame(wall);
            if (f == null || f.Height <= 0)
                return null;

            var vLines = GridLines(f, false);
            var uLines = GridLines(f, true);
            int colCount = vLines.Count + 1;
            int rowCount = uLines.Count + 1;

            var vBounds = new List<double> { 0.0 };
            vBounds.AddRange(vLines.Select(x => x.At));
            vBounds.Add(f.Length);

            var uBounds = new List<double> { 0.0 };
            uBounds.AddRange(uLines.Select(x => x.At));
            uBounds.Add(f.Height);

            var colSizes = vBounds.Zip(vBounds.Skip(1), (p, q) => Math.Round(ctx.FromFeet(q - p), 4)).ToList();
            var rowSizes = uBounds.Zip(uBounds.Skip(1), (p, q) => Math.Round(ctx.FromFeet(q - p), 4)).ToList();

            var wallTypeSnap = ReadCurtainWallTypeSnapshot(wall.Document, wall.WallType);
            var defaultMullionBySlot = new Dictionary<string, string>(StringComparer.Ordinal)
            {
                ["left"] = wallTypeSnap.VerticalBorder1Mullion,
                ["right"] = wallTypeSnap.VerticalBorder2Mullion,
                ["bottom"] = wallTypeSnap.HorizontalBorder1Mullion,
                ["top"] = wallTypeSnap.HorizontalBorder2Mullion,
                ["vertical"] = wallTypeSnap.VerticalInteriorMullion,
                ["horizontal"] = wallTypeSnap.HorizontalInteriorMullion
            };

            // 1. Removed interior grid segments from CurtainGridLine.SkippedSegmentCurves
            var skippedSegments = ReadSkippedGridSegments(f, vLines, uLines, vBounds, uBounds);

            // 2. Present mullions by segment (including border lines and non-default orientation)
            var presentMullions = new List<(bool Horizontal, int LineIndex, int SegmentIndex, string MullionTypeName, double? RotationDeg, bool Mirrored)>();
            var mullionLookup = new Dictionary<(bool Horizontal, int LineIndex, int SegmentIndex), Mullion>();
            foreach (bool horizontal in new[] { false, true })
            {
                var axisBounds = horizontal ? uBounds : vBounds;
                var crossBounds = horizontal ? vBounds : uBounds;
                for (int lineIdx = 0; lineIdx < axisBounds.Count; lineIdx++)
                {
                    double at = axisBounds[lineIdx];
                    for (int segIdx = 0; segIdx < crossBounds.Count - 1; segIdx++)
                    {
                        double mid = (crossBounds[segIdx] + crossBounds[segIdx + 1]) / 2.0;
                        var m = FindMullionAt(f, horizontal, at, mid);
                        if (m != null && m.MullionType != null && !string.IsNullOrWhiteSpace(m.MullionType.Name))
                        {
                            bool mirrored = false;
                            try { mirrored = m.IsWorkPlaneFlipped || m.FacingFlipped || m.HandFlipped; } catch { }
                            double? instRotDeg = null;
                            try
                            {
                                var mp = m.get_Parameter(BuiltInParameter.MULLION_ANGLE);
                                if (mp != null && !mp.IsReadOnly && mp.HasValue && mp.StorageType == StorageType.Double)
                                {
                                    double typeAng = (m.MullionType.get_Parameter(BuiltInParameter.MULLION_ANGLE)?.AsDouble() ?? 0.0) * 180.0 / Math.PI;
                                    double deg = mp.AsDouble() * 180.0 / Math.PI;
                                    if (Math.Abs(deg - typeAng) > 0.05)
                                        instRotDeg = deg;
                                }
                            }
                            catch { }
                            presentMullions.Add((horizontal, lineIdx, segIdx, m.MullionType.Name, instRotDeg, mirrored));
                            mullionLookup[(horizontal, lineIdx, segIdx)] = m;
                        }
                    }
                }
            }

            // 3. Per-cell panels (anchor cell for merged panels, excluding curtain doors/windows)
            var panelEntriesForPull = new List<(int Column, int Row, string PanelTypeName, string PanelFullName)>();
            var seenPanelIds = new HashSet<long>();
            foreach (var cell in ReadCells(f).OrderBy(c => c.Column).ThenBy(c => c.Row))
            {
                if (cell.Filling == null || IsCurtainInsert(cell.Filling))
                    continue;
                var resolved = ResolveCurtainPanelElement(wall.Document, cell.Filling);
                if (resolved == null || IsCurtainInsert(resolved) || IsOwnTrackedCurtainPart(resolved, wallSyncKey))
                    continue;
                if (!seenPanelIds.Add(resolved.Id.Value))
                    continue;
                string typeName = GetCurtainPanelTypeName(resolved);
                string fullName = typeName;
                if (resolved is FamilyInstance pfi && pfi.Symbol != null && !string.IsNullOrWhiteSpace(pfi.Symbol.FamilyName))
                    fullName = pfi.Symbol.FamilyName + ": " + pfi.Symbol.Name;
                panelEntriesForPull.Add((cell.Column, cell.Row, typeName, fullName));
            }

            // 4. Per-node mullion joins inferred from mullion curve endpoints at grid intersections
            var nodeJoins = new List<(int UIndex, int VIndex, string Continuous)>();
            for (int uIdx = 0; uIdx <= rowCount; uIdx++)
            {
                for (int vIdx = 0; vIdx <= colCount; vIdx++)
                {
                    var vSpans = new List<(double Z0, double Z1, double WidthFt)>();
                    var hSpans = new List<(double U0, double U1, double WidthFt)>();

                    void AddVert(int rSeg)
                    {
                        if (rSeg < 0 || rSeg >= rowCount) return;
                        if (mullionLookup.TryGetValue((false, vIdx, rSeg), out var m) && m.LocationCurve != null)
                        {
                            double z0 = m.LocationCurve.GetEndPoint(0).Z - f.BaseZ;
                            double z1 = m.LocationCurve.GetEndPoint(1).Z - f.BaseZ;
                            double w = (m.MullionType?.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH1)?.AsDouble() ?? 0.08)
                                     + (m.MullionType?.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH2)?.AsDouble() ?? 0.08);
                            vSpans.Add((z0, z1, w));
                        }
                    }
                    void AddHoriz(int cSeg)
                    {
                        if (cSeg < 0 || cSeg >= colCount) return;
                        if (mullionLookup.TryGetValue((true, uIdx, cSeg), out var m) && m.LocationCurve != null)
                        {
                            double u0 = f.Along(m.LocationCurve.GetEndPoint(0));
                            double u1 = f.Along(m.LocationCurve.GetEndPoint(1));
                            double w = (m.MullionType?.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH1)?.AsDouble() ?? 0.08)
                                     + (m.MullionType?.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH2)?.AsDouble() ?? 0.08);
                            hSpans.Add((u0, u1, w));
                        }
                    }

                    AddVert(uIdx - 1);
                    AddVert(uIdx);
                    AddHoriz(vIdx - 1);
                    AddHoriz(vIdx);

                    string detected = CurtainFidelityHelper.DetectNodeContinuousDirection(vBounds[vIdx], uBounds[uIdx], vSpans, hSpans);
                    if (detected != null)
                        nodeJoins.Add((uIdx, vIdx, detected));
                }
            }

            // 5. Uniform part parameters
            var mullionParamSets = GetCurtainWallMullionElements(wall)
                .Select(m => SyncEngine.ReadPulledElementParameters(m, extraParams))
                .ToList();
            var uniformMullions = IntersectUniformParameters(mullionParamSets);

            var panelParamEntries = GetCurtainWallPanelsExcludingOwn(wall, wallSyncKey, claimedCells: null)
                .Select(p => (GetCurtainPanelTypeName(p), SyncEngine.ReadPulledElementParameters(p, extraParams)))
                .ToList();
            var (uniformPanels, byTypePanels) = SplitUniformCurtainPanelParameters(panelParamEntries);

            return CurtainFidelityHelper.BuildCanonicalPulledCurtainSpec(
                colSizes,
                rowSizes,
                wallTypeSnap.DefaultPanelName,
                wallTypeSnap.DefaultPanelFullName,
                wallTypeSnap.ContinuousJoinCondition,
                defaultMullionBySlot,
                skippedSegments,
                presentMullions,
                panelEntriesForPull,
                nodeJoins,
                uniformMullions,
                uniformPanels,
                byTypePanels);
        }

        private static PulledCurtainMaterialSpec ReadPulledMaterialSpec(Document doc, ElementType type)
        {
            if (doc == null || type == null || !type.IsValidObject)
                return null;
            try
            {
                var matId = type.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM)?.AsElementId();
                if (matId == null || matId == ElementId.InvalidElementId)
                    return null;
                if (!(doc.GetElement(matId) is Material mat) || string.IsNullOrWhiteSpace(mat.Name))
                    return null;
                var spec = new PulledCurtainMaterialSpec
                {
                    Name = mat.Name.Trim(),
                    Transparency = mat.Transparency
                };
                if (mat.Color != null && mat.Color.IsValid)
                    spec.ColorRgb = new[] { (int)mat.Color.Red, (int)mat.Color.Green, (int)mat.Color.Blue };
                return spec;
            }
            catch
            {
                return null;
            }
        }

        /// <summary>
        /// Registers referenced curtain wall type, mullion types, panel types, and materials into pull output lists.
        /// </summary>
        internal static void RegisterPulledCurtainSystemTypesAndMaterials(
            Document doc,
            Wall wall,
            List<object> outSystemTypes,
            HashSet<string> seenSystemTypeKeys,
            List<object> outMaterials,
            HashSet<string> seenMaterialKeys,
            Dictionary<long, MullionProfileSpec> mullionProfileCache = null)
        {
            if (doc == null || wall?.WallType == null || wall.WallType.Kind != WallKind.Curtain)
                return;

            var mullionTypes = new List<MullionType>();
            var seenMullionTypeIds = new HashSet<long>();
            void CollectMullionType(MullionType mt)
            {
                if (mt != null && mt.IsValidObject && seenMullionTypeIds.Add(mt.Id.Value))
                    mullionTypes.Add(mt);
            }

            foreach (var bip in new[]
            {
                BuiltInParameter.AUTO_MULLION_INTERIOR_VERT,
                BuiltInParameter.AUTO_MULLION_BORDER1_VERT,
                BuiltInParameter.AUTO_MULLION_BORDER2_VERT,
                BuiltInParameter.AUTO_MULLION_INTERIOR_HORIZ,
                BuiltInParameter.AUTO_MULLION_BORDER1_HORIZ,
                BuiltInParameter.AUTO_MULLION_BORDER2_HORIZ
            })
            {
                try
                {
                    var id = wall.WallType.get_Parameter(bip)?.AsElementId();
                    if (id != null && id != ElementId.InvalidElementId)
                        CollectMullionType(doc.GetElement(id) as MullionType);
                }
                catch { }
            }

            if (wall.CurtainGrid != null)
            {
                foreach (var mid in wall.CurtainGrid.GetMullionIds())
                {
                    if (doc.GetElement(mid) is Mullion m)
                        CollectMullionType(m.MullionType);
                }
            }

            foreach (var mt in mullionTypes.OrderBy(t => t.Name, StringComparer.OrdinalIgnoreCase))
            {
                var snap = ReadMullionTypeSnapshot(doc, mt, includeProfileGeometry: true, profileCache: mullionProfileCache);
                CurtainFidelityHelper.TryRegisterPulledMullionSystemType(snap, outSystemTypes, seenSystemTypeKeys);
                var matSpec = ReadPulledMaterialSpec(doc, mt);
                CurtainFidelityHelper.TryRegisterPulledMaterial(matSpec, outMaterials, seenMaterialKeys);
            }

            var panelTypes = new List<ElementType>();
            var seenPanelTypeIds = new HashSet<long>();
            void CollectPanelType(ElementType pt)
            {
                if (pt != null && pt.IsValidObject && seenPanelTypeIds.Add(pt.Id.Value))
                    panelTypes.Add(pt);
            }

            try
            {
                var autoPanelId = wall.WallType.get_Parameter(BuiltInParameter.AUTO_PANEL_WALL)?.AsElementId();
                if (autoPanelId != null && autoPanelId != ElementId.InvalidElementId)
                    CollectPanelType(doc.GetElement(autoPanelId) as ElementType);
            }
            catch { }

            if (wall.CurtainGrid != null)
            {
                foreach (var pid in wall.CurtainGrid.GetPanelIds())
                {
                    var raw = doc.GetElement(pid);
                    var resolved = ResolveCurtainPanelElement(doc, raw);
                    if (resolved == null || IsCurtainInsert(resolved))
                        continue;
                    if (resolved is Wall)
                        continue;
                    var tid = resolved.GetTypeId();
                    if (tid != null && tid != ElementId.InvalidElementId)
                        CollectPanelType(doc.GetElement(tid) as ElementType);
                }
            }

            foreach (var pt in panelTypes.OrderBy(t => t.Name, StringComparer.OrdinalIgnoreCase))
            {
                var snap = ReadCurtainPanelTypeSnapshot(doc, pt);
                CurtainFidelityHelper.TryRegisterPulledPanelSystemType(snap, outSystemTypes, seenSystemTypeKeys);
                var matSpec = ReadPulledMaterialSpec(doc, pt);
                CurtainFidelityHelper.TryRegisterPulledMaterial(matSpec, outMaterials, seenMaterialKeys);
            }

            var wtSnap = ReadCurtainWallTypeSnapshot(doc, wall.WallType);
            CurtainFidelityHelper.TryRegisterPulledCurtainWallSystemType(wtSnap, outSystemTypes, seenSystemTypeKeys);
        }

        /// <summary>Cell of a pulled curtain wall door or window; null when it is not in a curtain wall.</summary>
        internal static Dictionary<string, object> ReadCellForPull(FamilyInstance fi)
        {
            if (!IsCurtainInsert(fi) || !(fi.Host is Wall w))
                return null;
            var f = ReadCurtainFrame(w);
            var cell = f == null ? null : ReadCells(f).OrderBy(c => c.Column).ThenBy(c => c.Row).FirstOrDefault(c => c.Filling?.Id == fi.Id);
            return cell == null
                ? null
                : new Dictionary<string, object>(StringComparer.Ordinal) { ["column"] = cell.Column, ["row"] = cell.Row };
        }
    }
}
