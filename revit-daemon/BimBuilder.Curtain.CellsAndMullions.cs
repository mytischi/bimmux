using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    internal static partial class BimBuilder
    {
        // ------------------------------------------------------------------
        // Cells
        // ------------------------------------------------------------------

        private sealed class CurtainCell
        {
            public int Column, Row;
            public double Left, Right, Bottom, Top;
            public FamilyInstance Filling;
        }

        /// <summary>
        /// Reads interior grid segments currently removed via <c>CurtainGridLine.RemoveSegment</c>.
        /// </summary>
        private static List<(bool Horizontal, int LineIndex, int SegmentIndex)> ReadSkippedGridSegments(
            CurtainFrame f,
            IReadOnlyList<(CurtainGridLine Line, double At)> vLines,
            IReadOnlyList<(CurtainGridLine Line, double At)> uLines,
            IReadOnlyList<double> vBounds,
            IReadOnlyList<double> uBounds)
        {
            var skippedSegments = new List<(bool Horizontal, int LineIndex, int SegmentIndex)>();
            foreach (bool horizontal in new[] { false, true })
            {
                var lines = horizontal ? uLines : vLines;
                var crossBounds = horizontal ? vBounds : uBounds;
                for (int lineIdx = 0; lineIdx < lines.Count; lineIdx++)
                {
                    try
                    {
                        foreach (Curve seg in lines[lineIdx].Line.SkippedSegmentCurves)
                        {
                            for (int s = 0; s < crossBounds.Count - 1; s++)
                            {
                                double mid = (crossBounds[s] + crossBounds[s + 1]) / 2.0;
                                if (InSegment(f, horizontal, seg, mid))
                                    skippedSegments.Add((horizontal, lineIdx, s));
                            }
                        }
                    }
                    catch { }
                }
            }
            return skippedSegments;
        }

        /// <summary>
        /// Cells of the wall with what fills them now (a system panel, a door, a window), matched 1-to-1
        /// against connected merged components so non-rectangular merged panels never steal neighbor cells.
        /// </summary>
        private static List<CurtainCell> ReadCells(CurtainFrame f)
        {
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

            var cells = new List<CurtainCell>();
            var cellLookup = new Dictionary<(int Column, int Row), CurtainCell>();
            for (int c = 0; c < colCount; c++)
            {
                for (int r = 0; r < rowCount; r++)
                {
                    var cell = new CurtainCell
                    {
                        Column = c,
                        Row = r,
                        Left = vBounds[c],
                        Right = vBounds[c + 1],
                        Bottom = uBounds[r],
                        Top = uBounds[r + 1]
                    };
                    cells.Add(cell);
                    cellLookup[(c, r)] = cell;
                }
            }

            var skipped = ReadSkippedGridSegments(f, vLines, uLines, vBounds, uBounds);
            var components = CurtainFidelityHelper.ComputeMergedCellComponents(colCount, rowCount, skipped);

            var panelGeoms = new List<(FamilyInstance Panel, double? MinAlong, double? MaxAlong, double? MinZ, double? MaxZ, double? OriginAlong, double? OriginZ)>();
            foreach (var id in f.Wall.CurtainGrid.GetPanelIds())
            {
                if (!(f.Wall.Document.GetElement(id) is FamilyInstance panel))
                    continue;
                double? minAlong = null, maxAlong = null, minZ = null, maxZ = null;
                try
                {
                    var bb = panel.get_BoundingBox(null);
                    if (bb != null && bb.Min != null && bb.Max != null)
                    {
                        var corners = new[]
                        {
                            new XYZ(bb.Min.X, bb.Min.Y, bb.Min.Z),
                            new XYZ(bb.Max.X, bb.Min.Y, bb.Min.Z),
                            new XYZ(bb.Min.X, bb.Max.Y, bb.Min.Z),
                            new XYZ(bb.Max.X, bb.Max.Y, bb.Min.Z)
                        };
                        minAlong = corners.Min(p => f.Along(p));
                        maxAlong = corners.Max(p => f.Along(p));
                        minZ = bb.Min.Z - f.BaseZ;
                        maxZ = bb.Max.Z - f.BaseZ;
                    }
                }
                catch { }

                double? originAlong = null, originZ = null;
                try
                {
                    var o = panel.GetTransform().Origin;
                    originAlong = f.Along(o);
                    originZ = o.Z - f.BaseZ;
                }
                catch { }

                panelGeoms.Add((panel, minAlong, maxAlong, minZ, maxZ, originAlong, originZ));
            }

            var assigned = CurtainFidelityHelper.AssignPanelsToMergedComponents(
                colCount, rowCount, vBounds, uBounds, components, panelGeoms);
            foreach (var kv in assigned)
            {
                if (cellLookup.TryGetValue(kv.Key, out var cell))
                    cell.Filling = kv.Value;
            }
            return cells;
        }

        private static CurtainCell RequireCell(CurtainFrame f, int column, int row, string syncKey)
        {
            var cells = ReadCells(f);
            var cell = cells.FirstOrDefault(c => c.Column == column && c.Row == row);
            if (cell?.Filling == null)
            {
                throw CurtainEx(
                    "CURTAIN_CELL_NOT_FOUND",
                    $"'{syncKey}': curtain wall has no cell column {column}, row {row} that can take a panel (columns 0..{cells.Max(c => c.Column)}, rows 0..{cells.Max(c => c.Row)}).",
                    syncKey);
            }
            return cell;
        }

        internal static bool IsCurtainInsert(Element e)
        {
            long cat = e?.Category?.Id.Value ?? 0L;
            return cat == (long)BuiltInCategory.OST_Doors || cat == (long)BuiltInCategory.OST_Windows;
        }

        private static Element SetCellFilling(Document doc, CurtainFrame f, FamilyInstance filling, ElementId typeId)
        {
            if (filling.GetTypeId() == typeId)
                return filling;
            if (filling.Pinned)
                filling.Pinned = false;
            var type = doc.GetElement(typeId) as ElementType;
            return f.Wall.CurtainGrid.ChangePanelType(filling, type) ?? filling;
        }

        private static void SyncCellPanels(BimBuildContext b, CurtainFrame f, Dictionary<string, object> spec, string syncKey)
        {
            var wanted = new Dictionary<(int, int), ElementId>();
            if (spec.TryGetValue("panels", out var raw) && raw is IList<object> list)
            {
                foreach (var item in list.OfType<Dictionary<string, object>>())
                {
                    if (!TryReadCell(item, out int c, out int r))
                        continue;
                    string name = JsonCodec.GetString(item, "type");
                    var type = FindPanelType(b, name);
                    if (type == null)
                        AddCurtainWarning(b, "CURTAIN_PANEL_TYPE_MISSING", syncKey, $"Panel type '{name}' for cell {c}/{r} is not in the project; the default panel stays.");
                    else
                        wanted[(c, r)] = type.Id;
                }
            }

            var typical = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_PANEL_WALL)?.AsElementId() ?? ElementId.InvalidElementId;
            var fillingById = new Dictionary<long, FamilyInstance>();
            var cellEntries = new List<(long PanelId, int Column, int Row, bool IsInsert)>();
            foreach (var cell in ReadCells(f))
            {
                if (cell.Filling == null)
                    continue;
                long panelId = cell.Filling.Id.Value;
                bool isInsert = IsCurtainInsert(cell.Filling);
                if (!isInsert && !fillingById.ContainsKey(panelId))
                    fillingById[panelId] = cell.Filling;
                cellEntries.Add((panelId, cell.Column, cell.Row, isInsert));
            }

            var (updates, unmatched) = CurtainFidelityHelper.PlanCellPanelUpdates(
                cellEntries,
                wanted,
                typical,
                hasDefaultType: typical != ElementId.InvalidElementId);

            foreach (var (panelId, targetTypeId) in updates)
            {
                if (fillingById.TryGetValue(panelId, out var filling) && filling.IsValidObject)
                    SetCellFilling(b.Doc, f, filling, targetTypeId);
            }
            foreach (var left in unmatched)
                AddCurtainWarning(b, "CURTAIN_CELL_NOT_FOUND", syncKey, $"No cell column {left.Column}, row {left.Row} for the panel in 'curtain.panels'.");
        }

        // ------------------------------------------------------------------
        // Removed interior grid segments / merged cells, per-segment mullions, per-node joins
        // ------------------------------------------------------------------

        private static void SyncRemovedGridSegments(BimBuildContext b, CurtainFrame f, Dictionary<string, object> spec, string syncKey)
        {
            b.Doc.Regenerate();
            var vLines = GridLines(f, false);
            var uLines = GridLines(f, true);
            int colCount = vLines.Count + 1;
            int rowCount = uLines.Count + 1;

            var invalid = new List<string>();
            var wantedList = CurtainFidelityHelper.ResolveRemovedGridSegments(spec, colCount, rowCount, invalid);
            foreach (var bad in invalid)
                AddCurtainWarning(b, "CURTAIN_GRID_SEGMENT_NOT_FOUND", syncKey, $"Invalid removed grid segment '{bad}' on curtain wall '{syncKey}'.");

            var wantedSet = new HashSet<(bool Horizontal, int LineIndex, int SegmentIndex)>(wantedList);

            var vBounds = new List<double> { 0.0 };
            vBounds.AddRange(vLines.Select(x => x.At));
            vBounds.Add(f.Length);

            var uBounds = new List<double> { 0.0 };
            uBounds.AddRange(uLines.Select(x => x.At));
            uBounds.Add(f.Height);

            bool changed = false;
            foreach (bool horizontal in new[] { false, true })
            {
                var lines = horizontal ? uLines : vLines;
                var crossBounds = horizontal ? vBounds : uBounds;
                int segCount = crossBounds.Count - 1;

                for (int lineIdx = 0; lineIdx < lines.Count; lineIdx++)
                {
                    var line = lines[lineIdx].Line;
                    double lineAt = lines[lineIdx].At;

                    // 1. Restore any previously skipped segment that is no longer in wantedSet.
                    try
                    {
                        var toRestore = new List<Curve>();
                        foreach (Curve seg in line.SkippedSegmentCurves)
                        {
                            bool stillWanted = false;
                            for (int s = 0; s < segCount; s++)
                            {
                                double segMid = (crossBounds[s] + crossBounds[s + 1]) / 2.0;
                                if (InSegment(f, horizontal, seg, segMid) && wantedSet.Contains((horizontal, lineIdx, s)))
                                {
                                    stillWanted = true;
                                    break;
                                }
                            }
                            if (!stillWanted)
                                toRestore.Add(seg);
                        }
                        foreach (var seg in toRestore)
                        {
                            try
                            {
                                line.AddSegment(seg);
                                changed = true;
                            }
                            catch (Exception ex)
                            {
                                AddCurtainWarning(b, "CURTAIN_GRID_SEGMENT_RESTORE_FAILED", syncKey,
                                    $"Could not restore {(horizontal ? "horizontal" : "vertical")} grid segment on line {lineIdx}: {ex.Message}");
                            }
                        }
                    }
                    catch { }

                    // 2. Remove wanted interior segments from ExistingSegmentCurves.
                    var targetSegIndices = wantedSet
                        .Where(x => x.Horizontal == horizontal && x.LineIndex == lineIdx)
                        .Select(x => x.SegmentIndex)
                        .OrderBy(x => x)
                        .ToList();
                    if (targetSegIndices.Count == 0)
                        continue;

                    foreach (int segIdx in targetSegIndices)
                    {
                        double segMid = (crossBounds[segIdx] + crossBounds[segIdx + 1]) / 2.0;
                        Curve matchCurve = null;
                        foreach (Curve seg in line.ExistingSegmentCurves)
                        {
                            if (InSegment(f, horizontal, seg, segMid))
                            {
                                matchCurve = seg;
                                break;
                            }
                        }
                        if (matchCurve == null)
                            continue;

                        try
                        {
                            // Remove any locked mullion sitting on this segment first so RemoveSegment never fails.
                            var m = FindMullionAt(f, horizontal, lineAt, segMid);
                            if (m != null)
                            {
                                if (m.Lock) m.Lock = false;
                                b.Doc.Delete(m.Id);
                            }
                            line.RemoveSegment(matchCurve);
                            changed = true;
                        }
                        catch (Exception ex)
                        {
                            AddCurtainWarning(b, "CURTAIN_GRID_SEGMENT_REMOVE_FAILED", syncKey,
                                $"Could not remove {(horizontal ? "horizontal" : "vertical")} grid line {lineIdx} segment {segIdx}: {ex.Message}");
                        }
                    }
                }
            }

            if (changed)
                b.Doc.Regenerate();
        }

        private static Mullion ChangeMullionTypeSafe(Document doc, CurtainFrame f, Mullion m, ElementId targetTypeId, bool horizontal, double at, double mid)
        {
            if (m == null || !m.IsValidObject || m.GetTypeId() == targetTypeId)
                return m;
            if (m.Lock) m.Lock = false;
            ElementId newId = m.ChangeTypeId(targetTypeId);
            if (newId != null && newId != ElementId.InvalidElementId)
            {
                if (doc.GetElement(newId) is Mullion replaced && replaced.IsValidObject)
                    return replaced;
            }
            if (!m.IsValidObject)
                return FindMullionAt(f, horizontal, at, mid);
            return m;
        }

        private static bool ApplyMullionSegmentOrientation(
            BimBuildContext b,
            Mullion m,
            double? desiredRotationDeg,
            bool desiredMirrored,
            string syncKey,
            string segLabel)
        {
            if (m == null || !m.IsValidObject)
                return false;

            bool canFlipWp = false, isWpFlipped = false;
            bool canFlipFacing = false, isFacingFlipped = false;
            bool canFlipHand = false, isHandFlipped = false;
            try { canFlipWp = m.CanFlipWorkPlane; isWpFlipped = m.IsWorkPlaneFlipped; } catch { }
            try { canFlipFacing = m.CanFlipFacing; isFacingFlipped = m.FacingFlipped; } catch { }
            try { canFlipHand = m.CanFlipHand; isHandFlipped = m.HandFlipped; } catch { }

            double typeAngleDeg = 0.0;
            try
            {
                var tp = m.MullionType?.get_Parameter(BuiltInParameter.MULLION_ANGLE);
                if (tp != null && tp.HasValue && tp.StorageType == StorageType.Double)
                    typeAngleDeg = tp.AsDouble() * 180.0 / Math.PI;
            }
            catch { }

            Parameter instAngleParam = null;
            double? currentAngleDeg = null;
            try
            {
                var p = m.get_Parameter(BuiltInParameter.MULLION_ANGLE);
                if (p != null && !p.IsReadOnly && p.StorageType == StorageType.Double)
                {
                    instAngleParam = p;
                    if (p.HasValue)
                        currentAngleDeg = p.AsDouble() * 180.0 / Math.PI;
                }
            }
            catch { }

            var plan = CurtainMullionProfileHelper.PlanMullionOrientation(
                desiredRotationDeg,
                desiredMirrored,
                canFlipWp,
                canFlipFacing,
                canFlipHand,
                isWpFlipped,
                isFacingFlipped,
                isHandFlipped,
                hasWritableAngleParam: instAngleParam != null,
                currentAngleDeg: currentAngleDeg,
                typeAngleDeg: typeAngleDeg);

            bool changed = false;
            try
            {
                if (plan.FlipWorkPlane)
                {
                    if (m.Lock) m.Lock = false;
                    m.IsWorkPlaneFlipped = !m.IsWorkPlaneFlipped;
                    changed = true;
                }
                else if (plan.FlipFacing)
                {
                    if (m.Lock) m.Lock = false;
                    m.flipFacing();
                    changed = true;
                }
                else if (plan.FlipHand)
                {
                    if (m.Lock) m.Lock = false;
                    m.flipHand();
                    changed = true;
                }

                if (plan.SetAngleDeg.HasValue && instAngleParam != null)
                {
                    if (m.Lock) m.Lock = false;
                    instAngleParam.Set(plan.SetAngleDeg.Value * Math.PI / 180.0);
                    changed = true;
                }
            }
            catch (Exception ex)
            {
                AddCurtainWarning(b, "CURTAIN_MULLION_ORIENTATION_UNSUPPORTED", syncKey,
                    $"Could not apply orientation on mullion {segLabel}: {ex.Message}");
            }

            if ((plan.UnsupportedFlip || plan.UnsupportedRotation) && !string.IsNullOrEmpty(plan.Diagnostic))
            {
                AddCurtainWarning(b, "CURTAIN_MULLION_ORIENTATION_UNSUPPORTED", syncKey,
                    $"Mullion {segLabel}: {plan.Diagnostic}");
            }

            return changed;
        }

        private static void SyncMullionTypes(
            BimBuildContext b,
            CurtainFrame f,
            Dictionary<string, object> spec,
            bool hasExplicitMullionTypes,
            string syncKey)
        {
            var vLines = GridLines(f, false);
            var uLines = GridLines(f, true);
            int colCount = vLines.Count + 1;
            int rowCount = uLines.Count + 1;

            var invalid = new List<string>();
            var overrides = CurtainFidelityHelper.ResolveMullionSegmentOverrides(spec, colCount, rowCount, invalid);
            foreach (var bad in invalid)
                AddCurtainWarning(b, "CURTAIN_MULLION_OVERRIDE_INVALID", syncKey, $"Invalid 'curtain.mullion_types' entry '{bad}'.");

            if (overrides.Count == 0 && !hasExplicitMullionTypes)
                return;

            var vBounds = new List<double> { 0.0 };
            vBounds.AddRange(vLines.Select(x => x.At));
            vBounds.Add(f.Length);

            var uBounds = new List<double> { 0.0 };
            uBounds.AddRange(uLines.Select(x => x.At));
            uBounds.Add(f.Height);

            MullionType ResolveOrEnsureMullionType(string typeName)
            {
                var mt = FindMullionType(b, typeName);
                if (mt != null)
                    return mt;
                var stubDef = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["kind"] = "mullion",
                    ["name"] = typeName
                };
                EnsureMullionType(b, stubDef, typeName, out _);
                return FindMullionType(b, typeName);
            }

            bool changed = false;
            foreach (var kv in overrides)
            {
                bool horizontal = kv.Key.Horizontal;
                int lineIdx = kv.Key.LineIndex;
                int segIdx = kv.Key.SegmentIndex;
                var ov = kv.Value;
                string wantedTypeName = ov.TypeName;
                string segLabel = $"{(horizontal ? "u" : "v")}[{lineIdx}][{segIdx}]";

                var targetMt = ResolveOrEnsureMullionType(wantedTypeName);
                if (targetMt == null)
                {
                    AddCurtainWarning(b, "CURTAIN_MULLION_TYPE_MISSING", syncKey,
                        $"Mullion type '{wantedTypeName}' in 'curtain.mullion_types' could not be found or created.");
                    continue;
                }

                var axisBounds = horizontal ? uBounds : vBounds;
                var crossBounds = horizontal ? vBounds : uBounds;
                double at = axisBounds[lineIdx];
                double mid = (crossBounds[segIdx] + crossBounds[segIdx + 1]) / 2.0;

                var m = FindMullionAt(f, horizontal, at, mid);
                if (m != null)
                {
                    if (m.GetTypeId() != targetMt.Id)
                    {
                        try
                        {
                            m = ChangeMullionTypeSafe(b.Doc, f, m, targetMt.Id, horizontal, at, mid);
                            changed = true;
                        }
                        catch (Exception ex)
                        {
                            AddCurtainWarning(b, "CURTAIN_MULLION_TYPE_CHANGE_FAILED", syncKey,
                                $"Failed changing mullion at {segLabel} to '{wantedTypeName}': {ex.Message}");
                        }
                    }
                    if (m != null && ApplyMullionSegmentOrientation(b, m, ov.RotationDeg, ov.Mirrored, syncKey, segLabel))
                        changed = true;
                }
                else if (lineIdx > 0 && lineIdx < axisBounds.Count - 1)
                {
                    // Interior line where the wall type had no default mullion: add it with the requested type.
                    var gridLine = (horizontal ? uLines : vLines)[lineIdx - 1].Line;
                    foreach (Curve seg in gridLine.ExistingSegmentCurves)
                    {
                        if (InSegment(f, horizontal, seg, mid))
                        {
                            try
                            {
                                gridLine.AddMullions(seg, targetMt, true);
                                changed = true;
                                var added = FindMullionAt(f, horizontal, at, mid);
                                if (added != null)
                                    ApplyMullionSegmentOrientation(b, added, ov.RotationDeg, ov.Mirrored, syncKey, segLabel);
                            }
                            catch (Exception ex)
                            {
                                AddCurtainWarning(b, "CURTAIN_MULLION_TYPE_CHANGE_FAILED", syncKey,
                                    $"Failed adding mullion '{wantedTypeName}' at {segLabel}: {ex.Message}");
                            }
                            break;
                        }
                    }
                }
            }

            // When mullion_types is explicitly provided, revert non-overridden mullions whose type drifted back to the wall type default.
            if (hasExplicitMullionTypes)
            {
                var defaultIdBySlot = new Dictionary<string, ElementId>(StringComparer.Ordinal)
                {
                    ["left"] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_BORDER1_VERT)?.AsElementId() ?? ElementId.InvalidElementId,
                    ["right"] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_BORDER2_VERT)?.AsElementId() ?? ElementId.InvalidElementId,
                    ["vertical"] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_INTERIOR_VERT)?.AsElementId() ?? ElementId.InvalidElementId,
                    ["bottom"] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_BORDER1_HORIZ)?.AsElementId() ?? ElementId.InvalidElementId,
                    ["top"] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_BORDER2_HORIZ)?.AsElementId() ?? ElementId.InvalidElementId,
                    ["horizontal"] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_INTERIOR_HORIZ)?.AsElementId() ?? ElementId.InvalidElementId
                };

                foreach (bool horizontal in new[] { false, true })
                {
                    var axisBounds = horizontal ? uBounds : vBounds;
                    var crossBounds = horizontal ? vBounds : uBounds;
                    for (int lineIdx = 0; lineIdx < axisBounds.Count; lineIdx++)
                    {
                        string slot = CurtainFidelityHelper.SlotNameForLine(horizontal, lineIdx, colCount, rowCount);
                        var defId = defaultIdBySlot[slot];
                        if (defId == ElementId.InvalidElementId)
                            continue;
                        double at = axisBounds[lineIdx];
                        for (int segIdx = 0; segIdx < crossBounds.Count - 1; segIdx++)
                        {
                            if (overrides.ContainsKey((horizontal, lineIdx, segIdx)))
                                continue;
                            double mid = (crossBounds[segIdx] + crossBounds[segIdx + 1]) / 2.0;
                            var m = FindMullionAt(f, horizontal, at, mid);
                            if (m != null)
                            {
                                string segLabel = $"{(horizontal ? "u" : "v")}[{lineIdx}][{segIdx}]";
                                if (m.GetTypeId() != defId)
                                {
                                    try
                                    {
                                        m = ChangeMullionTypeSafe(b.Doc, f, m, defId, horizontal, at, mid);
                                        changed = true;
                                    }
                                    catch { }
                                }
                                if (m != null && ApplyMullionSegmentOrientation(b, m, desiredRotationDeg: null, desiredMirrored: false, syncKey, segLabel))
                                    changed = true;
                            }
                        }
                    }
                }
            }

            if (changed)
                b.Doc.Regenerate();
        }

        private static void SyncMullionJoins(BimBuildContext b, CurtainFrame f, Dictionary<string, object> spec, string syncKey)
        {
            var vLines = GridLines(f, false);
            var uLines = GridLines(f, true);
            int colCount = vLines.Count + 1;
            int rowCount = uLines.Count + 1;

            var invalid = new List<string>();
            var joins = CurtainFidelityHelper.ResolveMullionJoinOverrides(spec, colCount, rowCount, invalid);
            foreach (var bad in invalid)
                AddCurtainWarning(b, "CURTAIN_MULLION_JOIN_INVALID", syncKey, $"Invalid 'curtain.mullion_joins' entry '{bad}'.");

            if (joins.Count == 0)
                return;

            var vBounds = new List<double> { 0.0 };
            vBounds.AddRange(vLines.Select(x => x.At));
            vBounds.Add(f.Length);

            var uBounds = new List<double> { 0.0 };
            uBounds.AddRange(uLines.Select(x => x.At));
            uBounds.Add(f.Height);

            bool changed = false;
            foreach (var kv in joins.OrderBy(x => x.Key.UIndex).ThenBy(x => x.Key.VIndex))
            {
                int uIdx = kv.Key.UIndex;
                int vIdx = kv.Key.VIndex;
                bool verticalContinuous = kv.Value == "vertical";

                double nodeAlong = vBounds[vIdx];
                double nodeZ = uBounds[uIdx];

                var vertMullions = new List<Mullion>();
                if (uIdx > 0)
                {
                    var m = FindMullionAt(f, false, nodeAlong, (uBounds[uIdx - 1] + uBounds[uIdx]) / 2.0);
                    if (m != null) vertMullions.Add(m);
                }
                if (uIdx < rowCount)
                {
                    var m = FindMullionAt(f, false, nodeAlong, (uBounds[uIdx] + uBounds[uIdx + 1]) / 2.0);
                    if (m != null) vertMullions.Add(m);
                }

                var horizMullions = new List<Mullion>();
                if (vIdx > 0)
                {
                    var m = FindMullionAt(f, true, nodeZ, (vBounds[vIdx - 1] + vBounds[vIdx]) / 2.0);
                    if (m != null) horizMullions.Add(m);
                }
                if (vIdx < colCount)
                {
                    var m = FindMullionAt(f, true, nodeZ, (vBounds[vIdx] + vBounds[vIdx + 1]) / 2.0);
                    if (m != null) horizMullions.Add(m);
                }

                var toBreak = verticalContinuous ? horizMullions : vertMullions;
                var toJoin = verticalContinuous ? vertMullions : horizMullions;

                foreach (var m in toBreak)
                {
                    try
                    {
                        if (m.Lock) m.Lock = false;
                        m.BreakMullion();
                        changed = true;
                    }
                    catch { }
                }
                foreach (var m in toJoin)
                {
                    try
                    {
                        if (m.Lock) m.Lock = false;
                        m.JoinMullion();
                        changed = true;
                    }
                    catch { }
                }
            }

            if (changed)
                b.Doc.Regenerate();
        }

        // ------------------------------------------------------------------
        // Mullions taken out of one side of a cell (a door without a sill bar, for example)
        // ------------------------------------------------------------------

        private static void SyncRemovedMullions(BimBuildContext b, CurtainFrame f, Dictionary<string, object> spec, string syncKey)
        {
            b.Doc.Regenerate();
            var cells = ReadCells(f);
            var edges = new List<(bool Horizontal, double At, double Mid, string Name)>();
            if (spec.TryGetValue("remove_mullions", out var raw) && raw is IList<object> list)
            {
                foreach (var item in list.OfType<Dictionary<string, object>>())
                {
                    if (!TryReadCell(item, out int c, out int r))
                        continue;
                    string side = (JsonCodec.GetString(item, "side", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                    var cell = cells.FirstOrDefault(x => x.Column == c && x.Row == r);
                    if (cell == null || !new[] { "bottom", "top", "left", "right" }.Contains(side))
                    {
                        AddCurtainWarning(b, "CURTAIN_CELL_NOT_FOUND", syncKey, $"No cell column {c}, row {r}, side '{side}' for 'curtain.remove_mullions'.");
                        continue;
                    }
                    bool horizontal = side == "bottom" || side == "top";
                    edges.Add((
                        horizontal,
                        side == "bottom" ? cell.Bottom : side == "top" ? cell.Top : side == "left" ? cell.Left : cell.Right,
                        horizontal ? (cell.Left + cell.Right) / 2.0 : (cell.Bottom + cell.Top) / 2.0,
                        $"{c}/{r} {side}"));
                }
            }

            // Interior mullions missing from a line although the type puts them there: an earlier exception that is gone now.
            var typeOf = new Dictionary<bool, ElementId>
            {
                [true] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_INTERIOR_HORIZ)?.AsElementId() ?? ElementId.InvalidElementId,
                [false] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_INTERIOR_VERT)?.AsElementId() ?? ElementId.InvalidElementId
            };
            foreach (bool horizontal in new[] { true, false })
            {
                if (!(b.Doc.GetElement(typeOf[horizontal]) is MullionType mt))
                    continue;
                foreach (var (line, at) in GridLines(f, horizontal))
                {
                    foreach (Curve seg in line.ExistingSegmentCurves)
                    {
                        double mid = AlongEdge(f, horizontal, seg.Evaluate(0.5, true));
                        if (edges.Any(e => e.Horizontal == horizontal && Math.Abs(e.At - at) < 1e-3 && InSegment(f, horizontal, seg, e.Mid)))
                            continue;
                        if (FindMullionAt(f, horizontal, at, mid) == null)
                        {
                            try { line.AddMullions(seg, mt, true); }
                            catch (Autodesk.Revit.Exceptions.ApplicationException ex)
                            {
                                AddCurtainWarning(b, "CURTAIN_MULLION_NOT_RESTORED", syncKey, $"A mullion was not put back on a grid line: {ex.Message}");
                            }
                        }
                    }
                }
            }

            foreach (var e in edges)
            {
                var m = FindMullionAt(f, e.Horizontal, e.At, e.Mid);
                if (m == null)
                    continue;
                if (m.Lock) m.Lock = false;
                b.Doc.Delete(m.Id);
            }
            b.Doc.Regenerate();
            WarnAboutMissingBorders(b, f, cells, edges, syncKey);
        }

        /// <summary>
        /// Revit puts border mullions on a wall only when the wall is made: the API has no call to add one later.
        /// </summary>
        private static void WarnAboutMissingBorders(
            BimBuildContext b, CurtainFrame f, List<CurtainCell> cells, List<(bool Horizontal, double At, double Mid, string Name)> removed, string syncKey)
        {
            var missing = new List<string>();
            int lastColumn = cells.Max(c => c.Column), lastRow = cells.Max(c => c.Row);
            foreach (var side in new[]
            {
                (Name: "left", Horizontal: false, Type: BuiltInParameter.AUTO_MULLION_BORDER1_VERT),
                (Name: "right", Horizontal: false, Type: BuiltInParameter.AUTO_MULLION_BORDER2_VERT),
                (Name: "bottom", Horizontal: true, Type: BuiltInParameter.AUTO_MULLION_BORDER1_HORIZ),
                (Name: "top", Horizontal: true, Type: BuiltInParameter.AUTO_MULLION_BORDER2_HORIZ)
            })
            {
                if (!(b.Doc.GetElement(f.Wall.WallType.get_Parameter(side.Type)?.AsElementId() ?? ElementId.InvalidElementId) is MullionType))
                    continue;
                foreach (var c in cells)
                {
                    if (side.Name == "left" ? c.Column != 0 : side.Name == "right" ? c.Column != lastColumn : side.Name == "bottom" ? c.Row != 0 : c.Row != lastRow)
                        continue;
                    double at = side.Name == "left" || side.Name == "bottom" ? 0.0 : side.Horizontal ? f.Height : f.Length;
                    double mid = side.Horizontal ? (c.Left + c.Right) / 2.0 : (c.Bottom + c.Top) / 2.0;
                    if (removed.Any(e => e.Horizontal == side.Horizontal && Math.Abs(e.At - at) < 1e-3 && Math.Abs(e.Mid - mid) < 1e-3))
                        continue;
                    if (FindMullionAt(f, side.Horizontal, at, mid) == null)
                        missing.Add($"{c.Column}/{c.Row} {side.Name}");
                }
            }
            if (missing.Count > 0)
                AddCurtainWarning(b, "CURTAIN_BORDER_MULLION_NOT_RESTORED", syncKey,
                    $"Border mullions are missing at cells (column/row side): {string.Join(", ", missing)}. The Revit API cannot add them to an existing wall; add them in Revit, or delete the wall and apply again.");
        }

        private static double AlongEdge(CurtainFrame f, bool horizontal, XYZ p) => horizontal ? f.Along(p) : p.Z - f.BaseZ;

        private static bool InSegment(CurtainFrame f, bool horizontal, Curve seg, double at)
        {
            double a = AlongEdge(f, horizontal, seg.GetEndPoint(0)), z = AlongEdge(f, horizontal, seg.GetEndPoint(1));
            return at > Math.Min(a, z) - 1e-4 && at < Math.Max(a, z) + 1e-4;
        }

        /// <summary>The mullion on the line <paramref name="at"/> that covers the point <paramref name="mid"/> along it.</summary>
        private static Mullion FindMullionAt(CurtainFrame f, bool horizontal, double at, double mid)
        {
            foreach (var id in f.Wall.CurtainGrid.GetMullionIds())
            {
                if (!(f.Wall.Document.GetElement(id) is Mullion m) || m.LocationCurve == null)
                    continue;
                var a = m.LocationCurve.GetEndPoint(0);
                var z = m.LocationCurve.GetEndPoint(1);
                bool isHorizontal = Math.Abs(a.Z - z.Z) < 1e-4;
                if (isHorizontal != horizontal)
                    continue;
                var c = m.LocationCurve.Evaluate(0.5, true);
                double line = horizontal ? c.Z - f.BaseZ : f.Along(c);
                // A border mullion lies inside the wall, so its axis is off the edge by up to its width.
                if (Math.Abs(line - at) > MullionReach(m, at, horizontal ? f.Height : f.Length))
                    continue;
                if (InSegment(f, horizontal, m.LocationCurve, mid))
                    return m;
            }
            return null;
        }

        private static double MullionReach(Mullion m, double at, double total)
        {
            bool border = at < 1e-4 || at > total - 1e-4;
            if (!border)
                return 1e-3;
            double w1 = m.MullionType?.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH1)?.AsDouble() ?? 0.1;
            double w2 = m.MullionType?.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH2)?.AsDouble() ?? 0.1;
            return w1 + w2 + 1e-3;
        }
    }
}
