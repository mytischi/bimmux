using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    internal static partial class SyncEngine
    {
        private static string ResolvePulledFilledRegionBoundaryStyle(
            Document doc,
            FilledRegion fr,
            out Category styleCat)
        {
            styleCat = null;
            if (doc == null || fr == null || !fr.IsValidObject)
                return null;

            var curveElemIds = new List<ElementId>();
            try
            {
                var depCurves = fr.GetDependentElements(new ElementClassFilter(typeof(CurveElement)));
                if (depCurves != null)
                    curveElemIds.AddRange(depCurves);
            }
            catch { }

            if (curveElemIds.Count == 0)
            {
                try
                {
                    var depSketches = fr.GetDependentElements(new ElementClassFilter(typeof(Sketch)));
                    if (depSketches != null)
                    {
                        foreach (var sid in depSketches)
                        {
                            if (doc.GetElement(sid) is Sketch sk)
                            {
                                foreach (var eid in sk.GetAllElements())
                                    curveElemIds.Add(eid);
                            }
                        }
                    }
                }
                catch { }
            }

            foreach (var cid in curveElemIds)
            {
                if (!(doc.GetElement(cid) is CurveElement ce) || !ce.IsValidObject)
                    continue;

                GraphicsStyle gs = ce.LineStyle as GraphicsStyle;
                if (gs == null)
                {
                    var gsId = ce.get_Parameter(BuiltInParameter.BUILDING_CURVE_GSTYLE)?.AsElementId();
                    if (gsId != null && gsId != ElementId.InvalidElementId)
                        gs = doc.GetElement(gsId) as GraphicsStyle;
                }
                if (gs == null)
                    continue;

                var cat = gs.GraphicsStyleCategory;
                bool isInvisible = cat != null && cat.Id.Value == (long)BuiltInCategory.OST_InvisibleLines;
                string rawName = cat?.Name ?? gs.Name;
                string normalized = ViewCoordProjector.NormalizePulledBoundaryLineStyle(rawName, isInvisible);
                if (normalized == null)
                    return null;
                styleCat = cat;
                return normalized;
            }

            return null;
        }

        private static string ResolvePulledRevisionCloudStyle(
            Document doc,
            View view,
            RevisionCloud rc,
            Dictionary<string, Category> allLineStyleCats,
            out Category styleCat)
        {
            styleCat = null;
            const string fallback = "Thin Lines";
            if (doc == null || view == null || rc == null || !rc.IsValidObject)
                return fallback;

            OverrideGraphicSettings ogs = null;
            try { ogs = view.GetElementOverrides(rc.Id); } catch { }

            bool hasColor = ogs != null && ogs.ProjectionLineColor != null && ogs.ProjectionLineColor.IsValid;
            bool hasWeight = ogs != null && ogs.ProjectionLineWeight > 0 && ogs.ProjectionLineWeight <= 16;
            bool hasPat = ogs != null && ogs.ProjectionLinePatternId != null && ogs.ProjectionLinePatternId != ElementId.InvalidElementId;

            if (hasColor || hasWeight || hasPat)
            {
                var rcMeta = ElementTracker.TryReadDrawingMeta(rc);
                string storedStyle = BimBuilder.TryReadFrameJsonString(rcMeta?.FrameJson, "style");
                if (!string.IsNullOrWhiteSpace(storedStyle) &&
                    allLineStyleCats != null &&
                    allLineStyleCats.TryGetValue(storedStyle.Trim(), out var storedCat) &&
                    storedCat != null)
                {
                    styleCat = storedCat;
                    return storedCat.Name;
                }

                if (allLineStyleCats != null)
                {
                    Category bestCat = null;
                    int bestScore = 0;
                    foreach (var kv in allLineStyleCats)
                    {
                        var cat = kv.Value;
                        if (cat == null) continue;
                        int score = 0;
                        bool mismatch = false;

                        if (hasColor)
                        {
                            var cc = cat.LineColor;
                            if (cc != null && cc.IsValid &&
                                cc.Red == ogs.ProjectionLineColor.Red &&
                                cc.Green == ogs.ProjectionLineColor.Green &&
                                cc.Blue == ogs.ProjectionLineColor.Blue)
                                score += 4;
                            else
                                mismatch = true;
                        }
                        if (hasWeight)
                        {
                            int? cw = cat.GetLineWeight(GraphicsStyleType.Projection);
                            if (cw.HasValue && cw.Value == ogs.ProjectionLineWeight)
                                score += 2;
                            else
                                mismatch = true;
                        }
                        if (hasPat)
                        {
                            var cp = cat.GetLinePatternId(GraphicsStyleType.Projection);
                            if (cp != null && cp == ogs.ProjectionLinePatternId)
                                score += 3;
                            else
                                mismatch = true;
                        }

                        if (!mismatch && score > bestScore)
                        {
                            bestScore = score;
                            bestCat = cat;
                        }
                    }

                    if (bestCat != null)
                    {
                        styleCat = bestCat;
                        return bestCat.Name;
                    }
                }
            }

            var metaFallback = ElementTracker.TryReadDrawingMeta(rc);
            string metaStyle = BimBuilder.TryReadFrameJsonString(metaFallback?.FrameJson, "style");
            if (!string.IsNullOrWhiteSpace(metaStyle) &&
                allLineStyleCats != null &&
                allLineStyleCats.TryGetValue(metaStyle.Trim(), out var mCat) &&
                mCat != null)
            {
                styleCat = mCat;
                return mCat.Name;
            }

            if (rc.Category != null && !string.IsNullOrWhiteSpace(rc.Category.Name) &&
                allLineStyleCats != null && allLineStyleCats.TryGetValue(rc.Category.Name, out var rcCat) &&
                rcCat != null)
            {
                styleCat = rcCat;
                return rcCat.Name;
            }

            return fallback;
        }

        private static Dictionary<string, object> ExtractPulledDrawingParameters(
            Element primaryElem,
            Element secondaryElem,
            bool isSheet)
        {
            var result = new Dictionary<string, object>(StringComparer.Ordinal);

            void CollectFrom(Element el)
            {
                if (el == null || !el.IsValidObject)
                    return;

                if (isSheet)
                {
                    var sheetBips = new[]
                    {
                        BuiltInParameter.SHEET_DRAWN_BY,
                        BuiltInParameter.SHEET_CHECKED_BY,
                        BuiltInParameter.SHEET_DESIGNED_BY,
                        BuiltInParameter.SHEET_APPROVED_BY,
                        BuiltInParameter.SHEET_ISSUE_DATE,
                        BuiltInParameter.SHEET_CURRENT_REVISION,
                        BuiltInParameter.SHEET_CURRENT_REVISION_DATE,
                        BuiltInParameter.SHEET_CURRENT_REVISION_DESCRIPTION
                    };
                    foreach (var bip in sheetBips)
                    {
                        var p = el.get_Parameter(bip);
                        if (p == null || p.IsReadOnly || !p.HasValue || p.StorageType == StorageType.ElementId)
                            continue;
                        string pName = p.Definition?.Name;
                        if (string.IsNullOrWhiteSpace(pName) || result.ContainsKey(pName))
                            continue;
                        var val = ReadPulledParameterValue(p);
                        if (val != null)
                            result[pName] = val;
                    }
                }
                else
                {
                    var symBips = new[]
                    {
                        BuiltInParameter.ALL_MODEL_MARK,
                        BuiltInParameter.ALL_MODEL_INSTANCE_COMMENTS
                    };
                    foreach (var bip in symBips)
                    {
                        var p = el.get_Parameter(bip);
                        if (p == null || p.IsReadOnly || !p.HasValue || p.StorageType == StorageType.ElementId)
                            continue;
                        string pName = p.Definition?.Name;
                        if (string.IsNullOrWhiteSpace(pName) || result.ContainsKey(pName))
                            continue;
                        var val = ReadPulledParameterValue(p);
                        if (val != null)
                            result[pName] = val;
                    }
                }

                foreach (Parameter p in el.Parameters)
                {
                    if (p == null || p.IsReadOnly || !p.HasValue || p.StorageType == StorageType.ElementId)
                        continue;
                    string pName = p.Definition?.Name;
                    if (string.IsNullOrWhiteSpace(pName) || result.ContainsKey(pName))
                        continue;

                    if (p.Definition is InternalDefinition idef)
                    {
                        var bip = idef.BuiltInParameter;
                        if (bip == BuiltInParameter.SHEET_NUMBER ||
                            bip == BuiltInParameter.SHEET_NAME ||
                            bip == BuiltInParameter.VIEW_NAME)
                            continue;

                        bool isCustom = p.IsShared || bip == BuiltInParameter.INVALID;
                        bool isAgr = pName.StartsWith("RUS_", StringComparison.OrdinalIgnoreCase) ||
                            pName.IndexOf("МССК", StringComparison.OrdinalIgnoreCase) >= 0;
                        if (!isCustom && !isAgr)
                            continue;
                    }

                    var val = ReadPulledParameterValue(p);
                    if (val != null)
                        result[pName] = val;
                }
            }

            CollectFrom(primaryElem);
            CollectFrom(secondaryElem);
            return result;
        }

        private static Dictionary<string, object> PullDrawingAnnotationSymbol(
            FamilyInstance symInst,
            TrackRecord eTrack,
            string viewSyncKey,
            DrawingViewFrame frame,
            CoordContext ctx)
        {
            if (symInst == null || !symInst.IsValidObject || symInst.Symbol == null)
                return null;

            string famName = symInst.Symbol.FamilyName?.Trim();
            string typeName = symInst.Symbol.Name?.Trim();
            if (string.IsNullOrEmpty(famName) || string.IsNullOrEmpty(typeName))
                return null;

            XYZ pos = null;
            if (symInst.Location is LocationPoint lp)
            {
                pos = lp.Point;
            }
            else
            {
                var bb = symInst.get_BoundingBox(frame.View) ?? symInst.get_BoundingBox(null);
                if (bb != null)
                    pos = 0.5 * (bb.Min + bb.Max);
            }
            if (pos == null)
                return null;

            var (atU, atV) = frame.UnprojectPoint(pos, ctx);

            double angleDeg = 0.0;
            try
            {
                var xf = symInst.GetTotalTransform();
                if (xf != null && xf.BasisX != null && xf.BasisX.GetLength() > 1e-6)
                {
                    XYZ bx = xf.BasisX.Normalize();
                    XYZ planeRight = frame.GetPlaneRight(ctx);
                    XYZ planeUp = frame.GetPlaneUp(ctx);
                    angleDeg = ViewCoordProjector.ExtractAnnotationSymbolAngleDeg(
                        bx.DotProduct(planeRight),
                        bx.DotProduct(planeUp),
                        symInst.Mirrored);
                }
            }
            catch
            {
                angleDeg = 0.0;
            }

            var symParams = ExtractPulledDrawingParameters(symInst, secondaryElem: null, isSheet: false);
            string symKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                ? eTrack.SyncKey
                : $"revit/annotation_symbol/{symInst.UniqueId}";

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = symKey,
                ["kind"] = "annotation_symbol",
                ["view_key"] = viewSyncKey,
                ["family_name"] = famName,
                ["type_name"] = typeName,
                ["at"] = new List<object> { Math.Round(atU, 4), Math.Round(atV, 4) },
                ["angle_deg"] = angleDeg,
                ["mirrored"] = symInst.Mirrored,
                ["parameters"] = symParams,
                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["unique_id"] = symInst.UniqueId ?? string.Empty,
                    ["element_id"] = symInst.Id.Value
                }
            };
        }

        private static string ResolvePulledTargetSyncKey(
            Element targetElem,
            Dictionary<long, string> pulledElementSyncKeys,
            Dictionary<long, string> detailCurveSyncKeyById)
        {
            if (targetElem == null || !targetElem.IsValidObject)
                return null;

            var tr = ElementTracker.TryRead(targetElem);
            if (!string.IsNullOrEmpty(tr?.SyncKey))
                return targetElem is DetailCurve ? ViewCoordProjector.GetBaseSyncKey(tr.SyncKey) : tr.SyncKey;

            if (detailCurveSyncKeyById != null && detailCurveSyncKeyById.TryGetValue(targetElem.Id.Value, out string dcKey) && !string.IsNullOrEmpty(dcKey))
                return dcKey;

            if (pulledElementSyncKeys != null && pulledElementSyncKeys.TryGetValue(targetElem.Id.Value, out string pulledKey) && !string.IsNullOrEmpty(pulledKey))
                return pulledKey;

            string kindSlug = InferFallbackPullTargetKind(targetElem);
            return $"revit/{kindSlug}/{targetElem.UniqueId}";
        }

        private static string InferFallbackPullTargetKind(Element el)
        {
            if (el is Grid) return "grid";
            if (el is Level) return "level";
            if (el is Wall) return "wall";
            if (el is Floor) return "floor";
            if (el is Ceiling) return "ceiling";
            if (el is RoofBase) return "roof";
            if (el is Toposolid) return "toposolid";
            if (el is Room) return "room";
            if (el is Area) return "area";
            if (el is DetailCurve) return "detail_line";
            if (el is FamilyInstance) return "family_instance";
            return "element";
        }

        private static Dictionary<string, object> PullDrawingTag(
            Document doc,
            Element tagEl,
            TrackRecord eTrack,
            string viewSyncKey,
            DrawingViewFrame frame,
            CoordContext ctx,
            Dictionary<long, string> pulledElementSyncKeys,
            Dictionary<long, string> detailCurveSyncKeyById)
        {
            Element hostElem = null;
            XYZ headPos = null;
            XYZ hostCenterPos = null;
            bool hasLeader = false;
            string famName = null;
            string typeName = null;
            string tagText = null;

            if (tagEl is IndependentTag itag)
            {
                if (itag.IsOrphaned)
                    return null;
                var localIds = itag.GetTaggedLocalElementIds();
                if (localIds != null && localIds.Count > 0)
                    hostElem = doc.GetElement(localIds.First());
                if (hostElem == null)
                    return null;

                headPos = itag.TagHeadPosition;
                hasLeader = itag.HasLeader;
                try { tagText = itag.TagText; }
                catch (Autodesk.Revit.Exceptions.InvalidOperationException) { tagText = null; }

                if (doc.GetElement(itag.GetTypeId()) is FamilySymbol sym)
                {
                    famName = sym.FamilyName;
                    typeName = sym.Name;
                }

                if (hasLeader && itag.LeaderEndCondition == LeaderEndCondition.Free)
                {
                    var taggedRefs = itag.GetTaggedReferences();
                    if (taggedRefs != null && taggedRefs.Count > 0)
                        hostCenterPos = itag.GetLeaderEnd(taggedRefs[0]);
                }
            }
            else if (tagEl is RoomTag rt)
            {
                if (rt.IsOrphaned || rt.Room == null)
                    return null;
                hostElem = rt.Room;
                headPos = rt.TagHeadPosition;
                hasLeader = rt.HasLeader;
                try { tagText = rt.TagText; }
                catch (Autodesk.Revit.Exceptions.InvalidOperationException) { tagText = null; }
                famName = rt.RoomTagType?.FamilyName;
                typeName = rt.RoomTagType?.Name;
                if (hasLeader)
                    hostCenterPos = rt.LeaderEnd;
            }
            else if (tagEl is AreaTag atag)
            {
                if (atag.IsOrphaned || atag.Area == null)
                    return null;
                hostElem = atag.Area;
                headPos = atag.TagHeadPosition;
                hasLeader = atag.HasLeader;
                try { tagText = atag.TagText; }
                catch (Autodesk.Revit.Exceptions.InvalidOperationException) { tagText = null; }
                famName = atag.AreaTagType?.FamilyName;
                typeName = atag.AreaTagType?.Name;
                if (hasLeader)
                    hostCenterPos = atag.LeaderEnd;
            }
            else
            {
                return null;
            }

            if (headPos == null)
                return null;

            if (hostCenterPos == null)
            {
                if (hostElem.Location is LocationPoint lp)
                    hostCenterPos = lp.Point;
                else if (hostElem.Location is LocationCurve lc && lc.Curve != null)
                    hostCenterPos = lc.Curve.Evaluate(0.5, true);
                else
                {
                    var bb = hostElem.get_BoundingBox(frame.View) ?? hostElem.get_BoundingBox(null);
                    if (bb != null)
                        hostCenterPos = 0.5 * (bb.Min + bb.Max);
                }
            }

            string targetKey = ResolvePulledTargetSyncKey(hostElem, pulledElementSyncKeys, detailCurveSyncKeyById);
            if (string.IsNullOrEmpty(targetKey))
                return null;

            var (atU, atV) = frame.UnprojectPoint(headPos, ctx);
            object hostCenterVal = null;
            if (hostCenterPos != null)
            {
                var (hcU, hcV) = frame.UnprojectPoint(hostCenterPos, ctx);
                hostCenterVal = new List<object> { Math.Round(hcU, 4), Math.Round(hcV, 4) };
            }

            object tagTypeVal = (!string.IsNullOrWhiteSpace(famName) && !string.IsNullOrWhiteSpace(typeName))
                ? new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["family_name"] = famName,
                    ["type_name"] = typeName
                }
                : null;

            string tagKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                ? eTrack.SyncKey
                : $"revit/tag/{tagEl.UniqueId}";

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = tagKey,
                ["kind"] = "tag",
                ["view_key"] = viewSyncKey,
                ["target_key"] = targetKey,
                ["at"] = new List<object> { Math.Round(atU, 4), Math.Round(atV, 4) },
                ["host_center"] = hostCenterVal,
                ["leader"] = hasLeader,
                ["field"] = null,
                ["tag_type"] = tagTypeVal,
                ["measured_text"] = string.IsNullOrWhiteSpace(tagText) ? null : tagText.Trim(),
                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["unique_id"] = tagEl.UniqueId ?? string.Empty,
                    ["element_id"] = tagEl.Id.Value
                }
            };
        }

        private static Dictionary<string, object> PullDrawingSpot(
            Document doc,
            SpotDimension spot,
            TrackRecord eTrack,
            string viewSyncKey,
            DrawingViewFrame frame,
            CoordContext ctx,
            Dictionary<long, string> pulledElementSyncKeys,
            Dictionary<long, string> detailCurveSyncKeyById)
        {
            string spotKind = null;
            var styleType = spot.SpotDimensionType?.StyleType ?? spot.DimensionType?.StyleType;
            if (styleType == DimensionStyleType.SpotElevation) spotKind = "elevation";
            else if (styleType == DimensionStyleType.SpotCoordinate) spotKind = "coordinate";
            else if (styleType == DimensionStyleType.SpotSlope) spotKind = "slope";
            else if (spot.Category != null)
            {
                long catVal = spot.Category.Id.Value;
                if (catVal == (long)BuiltInCategory.OST_SpotElevations) spotKind = "elevation";
                else if (catVal == (long)BuiltInCategory.OST_SpotCoordinates) spotKind = "coordinate";
                else if (catVal == (long)BuiltInCategory.OST_SpotSlopes) spotKind = "slope";
            }

            if (string.IsNullOrEmpty(spotKind))
                return null;

            XYZ origin = spot.Origin;
            if (origin == null)
                return null;

            string targetKey = null;
            if (spot.References != null)
            {
                foreach (Reference r in spot.References)
                {
                    if (r == null || r.ElementId == null || r.ElementId == ElementId.InvalidElementId)
                        continue;
                    var hostEl = doc.GetElement(r.ElementId);
                    if (hostEl != null)
                    {
                        targetKey = ResolvePulledTargetSyncKey(hostEl, pulledElementSyncKeys, detailCurveSyncKeyById);
                        break;
                    }
                }
            }

            var (atU, atV) = frame.UnprojectPoint(origin, ctx);
            object bendVal = null;
            object endVal = null;

            // SpotSlope and ordinate spots throw if LeaderHasShoulder / LeaderShoulderPosition / TextPosition are read
            if (spotKind != "slope")
            {
                bool hasLeader = (spot.get_Parameter(BuiltInParameter.SPOT_DIM_LEADER)?.AsInteger() ?? 0) != 0;
                if (hasLeader)
                {
                    try
                    {
                        if (spot.LeaderHasShoulder)
                        {
                            var sh = spot.LeaderShoulderPosition;
                            if (sh != null)
                            {
                                var (bu, bv) = frame.UnprojectPoint(sh, ctx);
                                bendVal = new List<object> { Math.Round(bu, 4), Math.Round(bv, 4) };
                            }
                        }
                    }
                    catch (Autodesk.Revit.Exceptions.InvalidOperationException)
                    {
                        bendVal = null;
                    }

                    try
                    {
                        var txtPos = spot.TextPosition;
                        if (txtPos != null && txtPos.DistanceTo(origin) > 1e-4)
                        {
                            var (eu, ev) = frame.UnprojectPoint(txtPos, ctx);
                            endVal = new List<object> { Math.Round(eu, 4), Math.Round(ev, 4) };
                        }
                    }
                    catch (Autodesk.Revit.Exceptions.InvalidOperationException)
                    {
                        endVal = null;
                    }
                }
            }

            var measured = new Dictionary<string, object>(StringComparer.Ordinal);
            if (spotKind == "elevation")
            {
                measured["elevation"] = Math.Round((origin.Z - ctx.OriginFeet.Z) / ctx.ToFeetFactor, 4);
            }
            else if (spotKind == "coordinate")
            {
                measured["east"] = Math.Round(atU, 4);
                measured["north"] = Math.Round(atV, 4);
            }

            string spotValStr = ReadSpotDisplayValueString(spot, spotKind);
            if (!string.IsNullOrWhiteSpace(spotValStr))
                measured["value_string"] = spotValStr;

            string spotKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                ? eTrack.SyncKey
                : $"revit/spot/{spot.UniqueId}";

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = spotKey,
                ["kind"] = "spot",
                ["view_key"] = viewSyncKey,
                ["spot_kind"] = spotKind,
                ["target_key"] = targetKey,
                ["at"] = new List<object> { Math.Round(atU, 4), Math.Round(atV, 4) },
                ["end"] = endVal,
                ["bend"] = bendVal,
                ["type_name"] = string.IsNullOrWhiteSpace(spot.DimensionType?.Name) ? null : spot.DimensionType.Name,
                ["relative_to"] = null,
                ["measured"] = measured,
                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["unique_id"] = spot.UniqueId ?? string.Empty,
                    ["element_id"] = spot.Id.Value
                }
            };
        }

        private static string ReadSpotDisplayValueString(SpotDimension spot, string spotKind)
        {
            if (spot == null)
                return null;

            string ReadParam(BuiltInParameter bip)
            {
                try
                {
                    var p = spot.get_Parameter(bip);
                    if (p == null || !p.HasValue)
                        return null;
                    string s = p.AsValueString();
                    if (string.IsNullOrWhiteSpace(s))
                        s = p.AsString();
                    return string.IsNullOrWhiteSpace(s) ? null : s.Trim();
                }
                catch (Autodesk.Revit.Exceptions.ApplicationException)
                {
                    return null;
                }
            }

            string upper = ReadParam(BuiltInParameter.SPOT_ELEV_SINGLE_OR_UPPER_VALUE)
                ?? ReadParam(BuiltInParameter.SPOT_ELEV_TOP_VALUE);
            string lower = ReadParam(BuiltInParameter.SPOT_ELEV_LOWER_VALUE)
                ?? ReadParam(BuiltInParameter.SPOT_ELEV_BOT_VALUE);

            if (!string.IsNullOrEmpty(upper) && !string.IsNullOrEmpty(lower) &&
                !string.Equals(upper, lower, StringComparison.Ordinal))
            {
                return $"{upper} / {lower}";
            }

            if (!string.IsNullOrEmpty(upper))
                return upper;
            if (!string.IsNullOrEmpty(lower))
                return lower;

            try
            {
                return string.IsNullOrWhiteSpace(spot.ValueString) ? null : spot.ValueString.Trim();
            }
            catch (Autodesk.Revit.Exceptions.ApplicationException)
            {
                return null;
            }
        }

        private static Dictionary<string, object> PullDrawingDimension(
            Document doc,
            Dimension dim,
            TrackRecord eTrack,
            string viewSyncKey,
            DrawingViewFrame frame,
            CoordContext ctx,
            Dictionary<long, string> pulledElementSyncKeys,
            Dictionary<long, string> detailCurveSyncKeyById,
            out bool isUnsupportedShape)
        {
            isUnsupportedShape = false;

            // Skip sketch / internal / weak / constraint dimensions
            if (dim.Category == null || dim.DimensionType == null)
                return null;

            long catVal = dim.Category.Id.Value;
            if (catVal == (long)BuiltInCategory.OST_WeakDims ||
                catVal == (long)BuiltInCategory.OST_Constraints ||
                catVal == (long)BuiltInCategory.OST_IOS_GeoLocations)
            {
                return null;
            }

            if (dim.DimensionShape == DimensionShape.Angular ||
                dim.DimensionShape == DimensionShape.Radial ||
                dim.DimensionShape == DimensionShape.Diameter ||
                dim.DimensionShape == DimensionShape.ArcLength)
            {
                isUnsupportedShape = true;
                return null;
            }

            if (dim.DimensionShape != DimensionShape.Linear)
                return null;

            if (dim.References == null || dim.References.Size < 2)
                return null;

            if (!(dim.Curve is Line dimLine))
                return null;

            XYZ lineDir = dimLine.Direction.Normalize();
            XYZ planeRight = frame.GetPlaneRight(ctx);
            XYZ planeUp = frame.GetPlaneUp(ctx);
            double dotR = Math.Abs(lineDir.DotProduct(planeRight));
            double dotU = Math.Abs(lineDir.DotProduct(planeUp));

            string dimKind = "aligned";
            string orient = null;
            if (dotR > 0.999)
                orient = "horizontal";
            else if (dotU > 0.999)
                orient = "vertical";

            var refsOut = new List<object>(dim.References.Size);
            foreach (Reference r in dim.References)
            {
                if (r == null || r.ElementId == null || r.ElementId == ElementId.InvalidElementId)
                    return null;
                Element targetEl = doc.GetElement(r.ElementId);
                if (targetEl == null || !targetEl.IsValidObject)
                    return null;
                string targetKey = ResolvePulledTargetSyncKey(targetEl, pulledElementSyncKeys, detailCurveSyncKeyById);
                if (string.IsNullOrEmpty(targetKey))
                    return null;

                refsOut.Add(DimensionReferenceResolver.BuildPulledDimRef(
                    doc, targetEl, targetKey, r, frame, ctx, lineDir));
            }

            if (refsOut.Count < 2)
                return null;

            // Never access dim.Origin on multi-segment dimensions (NumberOfSegments > 0 throws InvalidOperationException)
            XYZ originPt = AssociativeAnnotationHelpers.ResolveDimensionOrigin(
                dim.NumberOfSegments,
                getSingleOrigin: () => dim.Origin,
                getFirstSegmentOrigin: () => dim.Segments?.get_Item(0)?.Origin,
                getCurveOrigin: () => dimLine.Origin);
            var (laU, laV) = frame.UnprojectPoint(originPt, ctx);

            var topLevelOverrides = new DimensionTextOverrides(
                string.Empty, string.Empty, string.Empty, string.Empty, string.Empty);
            List<Dictionary<string, object>> segmentTextsOut = null;
            bool equality = false;
            var measuredOut = new List<object>();

            if (dim.NumberOfSegments == 0)
            {
                topLevelOverrides = new DimensionTextOverrides(
                    dim.Prefix,
                    dim.Suffix,
                    dim.Above,
                    dim.Below,
                    dim.ValueOverride);
                if (dim.Value.HasValue)
                    measuredOut.Add(Math.Round(dim.Value.Value / ctx.ToFeetFactor, 4));
            }
            else
            {
                if (AssociativeAnnotationHelpers.ShouldReadAreSegmentsEqual(dim.NumberOfSegments))
                {
                    try
                    {
                        equality = dim.AreSegmentsEqual;
                    }
                    catch (Autodesk.Revit.Exceptions.InvalidOperationException)
                    {
                        equality = false;
                    }
                }
                var segOverrides = new List<DimensionTextOverrides>(dim.NumberOfSegments);
                foreach (DimensionSegment seg in dim.Segments)
                {
                    segOverrides.Add(new DimensionTextOverrides(
                        seg.Prefix,
                        seg.Suffix,
                        seg.Above,
                        seg.Below,
                        seg.ValueOverride));
                    if (seg.Value.HasValue)
                        measuredOut.Add(Math.Round(seg.Value.Value / ctx.ToFeetFactor, 4));
                }
                (topLevelOverrides, segmentTextsOut) =
                    AssociativeAnnotationHelpers.FormatPulledDimensionTextOverrides(segOverrides);
            }

            string dimKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                ? eTrack.SyncKey
                : $"revit/dimension/{dim.UniqueId}";

            var dimOut = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = dimKey,
                ["kind"] = "dimension",
                ["view_key"] = viewSyncKey,
                ["dim_kind"] = dimKind,
                ["orient"] = orient,
                ["refs"] = refsOut,
                ["line_at"] = new List<object> { Math.Round(laU, 4), Math.Round(laV, 4) },
                ["type_name"] = string.IsNullOrWhiteSpace(dim.DimensionType?.Name) ? null : dim.DimensionType.Name,
                ["prefix"] = topLevelOverrides.Prefix,
                ["suffix"] = topLevelOverrides.Suffix,
                ["above"] = topLevelOverrides.Above,
                ["below"] = topLevelOverrides.Below,
                ["replace"] = topLevelOverrides.ValueOverride,
                ["equality"] = equality,
                ["measured"] = measuredOut,
                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["unique_id"] = dim.UniqueId ?? string.Empty,
                    ["element_id"] = dim.Id.Value
                }
            };

            if (segmentTextsOut != null && segmentTextsOut.Count > 0)
            {
                dimOut["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["segment_texts"] = new List<object>(segmentTextsOut)
                };
            }

            return dimOut;
        }

        internal static string ResolveEmittedAnnotationRef(string candidateName, ISet<string> emittedNames)
        {
            if (string.IsNullOrWhiteSpace(candidateName) || emittedNames == null)
                return null;
            string trimmed = candidateName.Trim();
            return emittedNames.Contains(trimmed) ? trimmed : null;
        }

        internal static Dictionary<string, object> BuildPulledLineStyleDefinition(
            string name,
            int pen,
            object colorRgb,
            string candidatePatternName,
            ISet<string> emittedLinePatterns)
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "line_style",
                ["name"] = name,
                ["pen"] = pen < 1 ? 1 : pen,
                ["color_rgb"] = colorRgb,
                ["pattern"] = ResolveEmittedAnnotationRef(candidatePatternName, emittedLinePatterns)
            };
        }

        private static void CollectPulledAnnotationTypes(
            Document doc,
            Dictionary<string, TextNoteType> textTypes,
            Dictionary<string, Category> lineStyleCats,
            Dictionary<string, FilledRegionType> filledRegionTypes,
            List<object> outAnnotationTypes)
        {
            var referencedLinePatterns = new Dictionary<string, LinePatternElement>(StringComparer.OrdinalIgnoreCase);
            var referencedFillPatterns = new Dictionary<string, FillPatternElement>(StringComparer.OrdinalIgnoreCase);

            // 1. Inspect line styles for line_pattern dependencies
            foreach (var kv in lineStyleCats.OrderBy(x => x.Key, StringComparer.OrdinalIgnoreCase))
            {
                var cat = kv.Value;
                if (cat == null) continue;
                var lpId = cat.GetLinePatternId(GraphicsStyleType.Projection);
                if (lpId != null && lpId != ElementId.InvalidElementId && lpId != LinePatternElement.GetSolidPatternId())
                {
                    if (doc.GetElement(lpId) is LinePatternElement lpe && !string.IsNullOrEmpty(lpe.Name) &&
                        !string.Equals(lpe.Name, "Solid", StringComparison.OrdinalIgnoreCase))
                    {
                        referencedLinePatterns[lpe.Name] = lpe;
                    }
                }
            }

            // 2. Inspect filled region types for fill_pattern dependencies
            foreach (var kv in filledRegionTypes.OrderBy(x => x.Key, StringComparer.OrdinalIgnoreCase))
            {
                var frt = kv.Value;
                if (frt.ForegroundPatternId != null && frt.ForegroundPatternId != ElementId.InvalidElementId &&
                    doc.GetElement(frt.ForegroundPatternId) is FillPatternElement fgFpe && !string.IsNullOrEmpty(fgFpe.Name))
                {
                    referencedFillPatterns[fgFpe.Name] = fgFpe;
                }
                if (frt.BackgroundPatternId != null && frt.BackgroundPatternId != ElementId.InvalidElementId &&
                    doc.GetElement(frt.BackgroundPatternId) is FillPatternElement bgFpe && !string.IsNullOrEmpty(bgFpe.Name))
                {
                    referencedFillPatterns[bgFpe.Name] = bgFpe;
                }
            }

            // Emit line_patterns and track which names were actually emitted
            var emittedLinePatterns = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var kv in referencedLinePatterns.OrderBy(x => x.Key, StringComparer.OrdinalIgnoreCase))
            {
                var lp = kv.Value.GetLinePattern();
                if (lp == null) continue;
                var segsOut = new List<object>();
                foreach (var seg in lp.GetSegments())
                {
                    if (seg.Type == LinePatternSegmentType.Dot)
                        segsOut.Add("dot");
                    else if (seg.Type == LinePatternSegmentType.Dash)
                        segsOut.Add(new Dictionary<string, object>(StringComparer.Ordinal) { ["dash"] = Math.Round(seg.Length * ViewCoordProjector.MmPerFoot, 4) });
                    else if (seg.Type == LinePatternSegmentType.Space)
                        segsOut.Add(new Dictionary<string, object>(StringComparer.Ordinal) { ["space"] = Math.Round(seg.Length * ViewCoordProjector.MmPerFoot, 4) });
                }
                if (segsOut.Count == 0) continue;
                outAnnotationTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["kind"] = "line_pattern",
                    ["name"] = kv.Key,
                    ["segments"] = segsOut
                });
                emittedLinePatterns.Add(kv.Key);
            }

            // Emit line_styles (every referenced style gets a valid entry, even fallback styles without a Revit Category)
            foreach (var kv in lineStyleCats.OrderBy(x => x.Key, StringComparer.OrdinalIgnoreCase))
            {
                var cat = kv.Value;
                if (cat == null)
                {
                    outAnnotationTypes.Add(BuildPulledLineStyleDefinition(
                        kv.Key,
                        pen: 1,
                        colorRgb: new List<object> { 0, 0, 0 },
                        candidatePatternName: null,
                        emittedLinePatterns: emittedLinePatterns));
                    continue;
                }

                int pen = cat.GetLineWeight(GraphicsStyleType.Projection) ?? 1;
                var col = cat.LineColor;
                object colorVal = (col != null && col.IsValid)
                    ? new List<object> { (int)col.Red, (int)col.Green, (int)col.Blue }
                    : null;
                string patName = null;
                var lpId = cat.GetLinePatternId(GraphicsStyleType.Projection);
                if (lpId != null && lpId != ElementId.InvalidElementId && lpId != LinePatternElement.GetSolidPatternId())
                {
                    if (doc.GetElement(lpId) is LinePatternElement lpe && !string.Equals(lpe.Name, "Solid", StringComparison.OrdinalIgnoreCase))
                        patName = lpe.Name;
                }

                outAnnotationTypes.Add(BuildPulledLineStyleDefinition(
                    kv.Key, pen, colorVal, patName, emittedLinePatterns));
            }

            // Emit fill_patterns and track which names were actually emitted
            var emittedFillPatterns = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var kv in referencedFillPatterns.OrderBy(x => x.Key, StringComparer.OrdinalIgnoreCase))
            {
                var fp = kv.Value.GetFillPattern();
                if (fp == null) continue;
                var linesOut = new List<object>();
                if (!fp.IsSolidFill)
                {
                    foreach (var g in fp.GetFillGrids())
                    {
                        var dashesOut = new List<object>();
                        var segs = g.GetSegments();
                        if (segs != null)
                        {
                            for (int i = 0; i < segs.Count; i++)
                            {
                                double lenMm = Math.Round(segs[i] * ViewCoordProjector.MmPerFoot, 4);
                                // Even index = dash (>= 0), odd index = space (negative in IR)
                                dashesOut.Add(i % 2 == 1 ? -Math.Abs(lenMm) : Math.Abs(lenMm));
                            }
                        }
                        linesOut.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["angle_deg"] = Math.Round(g.Angle * (180.0 / Math.PI), 4),
                            ["origin"] = new List<object>
                            {
                                Math.Round(g.Origin.U * ViewCoordProjector.MmPerFoot, 4),
                                Math.Round(g.Origin.V * ViewCoordProjector.MmPerFoot, 4)
                            },
                            ["shift"] = Math.Round(g.Shift * ViewCoordProjector.MmPerFoot, 4),
                            ["spacing"] = Math.Round(Math.Max(0.01, g.Offset * ViewCoordProjector.MmPerFoot), 4),
                            ["dashes"] = dashesOut
                        });
                    }
                }
                outAnnotationTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["kind"] = "fill_pattern",
                    ["name"] = kv.Key,
                    ["target"] = fp.Target == FillPatternTarget.Model ? "model" : "drafting",
                    ["lines"] = linesOut
                });
                emittedFillPatterns.Add(kv.Key);
            }

            // Emit filled_regions (only referencing fill_pattern names that were actually emitted)
            foreach (var kv in filledRegionTypes.OrderBy(x => x.Key, StringComparer.OrdinalIgnoreCase))
            {
                var frt = kv.Value;
                string rawFgName = (frt.ForegroundPatternId != null && frt.ForegroundPatternId != ElementId.InvalidElementId)
                    ? (doc.GetElement(frt.ForegroundPatternId) as FillPatternElement)?.Name
                    : null;
                string rawBgName = (frt.BackgroundPatternId != null && frt.BackgroundPatternId != ElementId.InvalidElementId)
                    ? (doc.GetElement(frt.BackgroundPatternId) as FillPatternElement)?.Name
                    : null;
                string fgName = ResolveEmittedAnnotationRef(rawFgName, emittedFillPatterns);
                string bgName = ResolveEmittedAnnotationRef(rawBgName, emittedFillPatterns);
                object fgCol = (frt.ForegroundPatternColor != null && frt.ForegroundPatternColor.IsValid)
                    ? new List<object> { (int)frt.ForegroundPatternColor.Red, (int)frt.ForegroundPatternColor.Green, (int)frt.ForegroundPatternColor.Blue }
                    : null;
                object bgCol = (frt.BackgroundPatternColor != null && frt.BackgroundPatternColor.IsValid)
                    ? new List<object> { (int)frt.BackgroundPatternColor.Red, (int)frt.BackgroundPatternColor.Green, (int)frt.BackgroundPatternColor.Blue }
                    : null;

                outAnnotationTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["kind"] = "filled_region",
                    ["name"] = kv.Key,
                    ["foreground"] = fgName,
                    ["foreground_color_rgb"] = fgCol,
                    ["background"] = bgName,
                    ["background_color_rgb"] = bgCol,
                    ["masking"] = frt.IsMasking
                });
            }

            // Emit text types
            foreach (var kv in textTypes.OrderBy(x => x.Key, StringComparer.OrdinalIgnoreCase))
            {
                var tnt = kv.Value;
                string font = tnt.get_Parameter(BuiltInParameter.TEXT_FONT)?.AsString();
                double sizeFt = tnt.get_Parameter(BuiltInParameter.TEXT_SIZE)?.AsDouble() ?? (2.5 * ViewCoordProjector.FeetPerMm);
                bool bold = (tnt.get_Parameter(BuiltInParameter.TEXT_STYLE_BOLD)?.AsInteger() ?? 0) != 0;
                bool italic = (tnt.get_Parameter(BuiltInParameter.TEXT_STYLE_ITALIC)?.AsInteger() ?? 0) != 0;
                bool underline = (tnt.get_Parameter(BuiltInParameter.TEXT_STYLE_UNDERLINE)?.AsInteger() ?? 0) != 0;
                double wf = tnt.get_Parameter(BuiltInParameter.TEXT_WIDTH_SCALE)?.AsDouble() ?? 1.0;
                bool border = (tnt.get_Parameter(BuiltInParameter.TEXT_BOX_VISIBILITY)?.AsInteger() ?? 0) != 0;
                double borderOffFt = tnt.get_Parameter(BuiltInParameter.LEADER_OFFSET_SHEET)?.AsDouble() ?? 0.0;
                int rawColor = tnt.get_Parameter(BuiltInParameter.LINE_COLOR)?.AsInteger() ?? 0;
                int cr = rawColor & 0xFF;
                int cg = (rawColor >> 8) & 0xFF;
                int cb = (rawColor >> 16) & 0xFF;

                outAnnotationTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["kind"] = "text",
                    ["name"] = kv.Key,
                    ["font"] = string.IsNullOrWhiteSpace(font) ? null : font.Trim(),
                    ["size_mm"] = Math.Round(Math.Max(0.1, sizeFt * ViewCoordProjector.MmPerFoot), 4),
                    ["bold"] = bold,
                    ["italic"] = italic,
                    ["underline"] = underline,
                    ["width_factor"] = Math.Round(wf > 0 ? wf : 1.0, 4),
                    ["letter_spacing_mm"] = null,
                    ["color_rgb"] = new List<object> { cr, cg, cb },
                    ["border"] = border,
                    ["border_offset_mm"] = Math.Round(Math.Max(0.0, borderOffFt * ViewCoordProjector.MmPerFoot), 4),
                    ["border_pen"] = null
                });
            }
        }
    }
}
