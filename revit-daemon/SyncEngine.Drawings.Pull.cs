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
        // ------------------------------------------------------------------
        // Pull: Drawings & Referenced Annotation Types (opt-in include_drawings)
        // ------------------------------------------------------------------

        private static void PullDrawingsFromDocument(
            Document doc,
            CoordContext ctx,
            bool trackedOnly,
            bool hasCategoryFilter,
            out List<object> outViews,
            out List<object> outItems,
            out List<object> outAnnotationTypes,
            out bool drawingsComplete,
            List<object> outDiagnostics,
            Dictionary<long, string> pulledElementSyncKeys = null)
        {
            outViews = new List<object>();
            outItems = new List<object>();
            outAnnotationTypes = new List<object>();
            bool hadSkipped = false;
            int skippedUnsupportedViews = 0;
            int skippedUnsupportedItems = 0;

            var referencedTextTypes = new Dictionary<string, TextNoteType>(StringComparer.OrdinalIgnoreCase);
            var referencedLineStyles = new Dictionary<string, Category>(StringComparer.OrdinalIgnoreCase);
            var referencedFillRegionTypes = new Dictionary<string, FilledRegionType>(StringComparer.OrdinalIgnoreCase);

            var allTextTypes = new Dictionary<string, TextNoteType>(StringComparer.OrdinalIgnoreCase);
            foreach (TextNoteType tnt in new FilteredElementCollector(doc).OfClass(typeof(TextNoteType)))
                if (!string.IsNullOrEmpty(tnt.Name) && !allTextTypes.ContainsKey(tnt.Name))
                    allTextTypes[tnt.Name] = tnt;

            var allLineStyleCats = new Dictionary<string, Category>(StringComparer.OrdinalIgnoreCase);
            var linesRootCat = doc.Settings?.Categories?.get_Item(BuiltInCategory.OST_Lines);
            if (linesRootCat != null && linesRootCat.SubCategories != null)
            {
                foreach (Category sub in linesRootCat.SubCategories)
                {
                    if (!string.IsNullOrEmpty(sub.Name) && !allLineStyleCats.ContainsKey(sub.Name))
                        allLineStyleCats[sub.Name] = sub;
                }
            }

            var seenPrimaryLevelFloor = new HashSet<long>();
            var seenPrimaryLevelCeiling = new HashSet<long>();
            double? revCloudSpacingPaperFt = null;
            try
            {
                var revSettings = RevisionSettings.GetRevisionSettings(doc);
                if (revSettings != null && revSettings.RevisionCloudSpacing > 1e-6)
                    revCloudSpacingPaperFt = revSettings.RevisionCloudSpacing;
            }
            catch
            {
                // Keep null fallback when document has no RevisionSettings
            }

            // Collect and order candidate views so plan views precede elevations/sections, parent views precede details, and sheets run last
            var planViews = new List<(View View, string Kind)>();
            var otherPrimaryViews = new List<(View View, string Kind)>();
            var detailViews = new List<View>();
            var sheetViews = new List<ViewSheet>();

            foreach (View v in new FilteredElementCollector(doc).OfClass(typeof(View)))
            {
                if (v == null || !v.IsValidObject || v.IsTemplate)
                    continue;

                if (v.ViewType == ViewType.ThreeD || v.ViewType == ViewType.Schedule ||
                    v.ViewType == ViewType.ProjectBrowser || v.ViewType == ViewType.SystemBrowser ||
                    v.ViewType == ViewType.Legend || v.ViewType == ViewType.Internal ||
                    v.ViewType == ViewType.Undefined || v.ViewType == ViewType.PanelSchedule ||
                    v.ViewType == ViewType.ColumnSchedule || v.ViewType == ViewType.Walkthrough ||
                    v.ViewType == ViewType.Rendering || v.ViewType == ViewType.CostReport ||
                    v.ViewType == ViewType.LoadsReport || v.ViewType == ViewType.PresureLossReport)
                {
                    continue;
                }

                if (v is ViewPlan && v.ViewType == ViewType.FloorPlan) planViews.Add((v, "floor_plan"));
                else if (v is ViewPlan && v.ViewType == ViewType.CeilingPlan) planViews.Add((v, "ceiling_plan"));
                else if (v is ViewSection && v.ViewType == ViewType.Section) otherPrimaryViews.Add((v, "section"));
                else if (v is ViewSection && v.ViewType == ViewType.Elevation) otherPrimaryViews.Add((v, "elevation"));
                else if (v is ViewDrafting && v.ViewType == ViewType.DraftingView) otherPrimaryViews.Add((v, "drafting"));
                else if (v.ViewType == ViewType.Detail) detailViews.Add(v);
                else if (v is ViewSheet vs && v.ViewType == ViewType.DrawingSheet) sheetViews.Add(vs);
            }

            // Pre-index ElevationMarkers by elevation ViewId so elevation pull can resolve mark & host_view_key in O(1)
            var elevationMarkersByViewId = new Dictionary<long, ElevationMarker>();
            if (otherPrimaryViews.Any(x => x.Kind == "elevation"))
            {
                foreach (ElevationMarker em in new FilteredElementCollector(doc).OfClass(typeof(ElevationMarker)))
                {
                    if (em == null || !em.IsValidObject) continue;
                    int maxViews = em.MaximumViewCount;
                    for (int idx = 0; idx < maxViews; idx++)
                    {
                        try
                        {
                            var evId = em.GetViewId(idx);
                            if (evId != null && evId != ElementId.InvalidElementId && !elevationMarkersByViewId.ContainsKey(evId.Value))
                                elevationMarkersByViewId[evId.Value] = em;
                        }
                        catch { }
                    }
                }
            }

            // Order detail views topologically by GetCalloutParentId so nested details follow their parent detail
            var orderedDetailViews = new List<View>(detailViews.Count);
            if (detailViews.Count > 0)
            {
                var detailById = detailViews.ToDictionary(d => d.Id.Value, d => d);
                var visited = new HashSet<long>();
                void VisitDetail(View d)
                {
                    if (!visited.Add(d.Id.Value)) return;
                    try
                    {
                        var pid = d.GetCalloutParentId();
                        if (pid != null && pid != ElementId.InvalidElementId && detailById.TryGetValue(pid.Value, out var parentDet))
                            VisitDetail(parentDet);
                    }
                    catch { }
                    orderedDetailViews.Add(d);
                }
                foreach (var d in detailViews)
                    VisitDetail(d);
            }

            var orderedViewsToPull = new List<(View View, string Kind)>(planViews.Count + otherPrimaryViews.Count + orderedDetailViews.Count + sheetViews.Count);
            orderedViewsToPull.AddRange(planViews);
            orderedViewsToPull.AddRange(otherPrimaryViews);
            foreach (var dv in orderedDetailViews)
                orderedViewsToPull.Add((dv, "detail"));
            foreach (var sv in sheetViews)
                orderedViewsToPull.Add((sv, "sheet"));

            var pulledViewSyncKeysById = new Dictionary<long, string>();
            var pulledViewFramesById = new Dictionary<long, DrawingViewFrame>();
            var pulledViewFramesByKey = new Dictionary<string, DrawingViewFrame>(StringComparer.Ordinal);

            foreach (var (v, viewKind) in orderedViewsToPull)
            {
                var vTrack = ElementTracker.TryRead(v);
                if (trackedOnly && vTrack == null)
                    continue;

                var vMeta = ElementTracker.TryReadDrawingMeta(v);
                string viewSyncKey = !string.IsNullOrEmpty(vTrack?.SyncKey)
                    ? vTrack.SyncKey
                    : $"revit/{viewKind}/{v.UniqueId}";

                DrawingViewFrame frame = null;
                Dictionary<string, object> viewDict = null;

                try
                {
                    frame = BimBuilder.BuildDrawingViewFrame(v, viewKind, ctx, vMeta?.FrameJson);

                    if (viewKind == "floor_plan" || viewKind == "ceiling_plan")
                    {
                        var lvl = v.GenLevel;
                        if (lvl == null)
                            continue;

                        bool isPrimary = viewKind == "floor_plan"
                            ? seenPrimaryLevelFloor.Add(lvl.Id.Value)
                            : seenPrimaryLevelCeiling.Add(lvl.Id.Value);

                        object cropVal = null;
                        if (v.CropBoxActive && v.CropBox != null)
                        {
                            var cb = v.CropBox;
                            var xf = cb.Transform ?? Transform.Identity;
                            var p00 = xf.OfPoint(new XYZ(cb.Min.X, cb.Min.Y, 0));
                            var p10 = xf.OfPoint(new XYZ(cb.Max.X, cb.Min.Y, 0));
                            var p11 = xf.OfPoint(new XYZ(cb.Max.X, cb.Max.Y, 0));
                            var p01 = xf.OfPoint(new XYZ(cb.Min.X, cb.Max.Y, 0));
                            var pts = new[]
                            {
                                frame.UnprojectPoint(p00, ctx),
                                frame.UnprojectPoint(p10, ctx),
                                frame.UnprojectPoint(p11, ctx),
                                frame.UnprojectPoint(p01, ctx)
                            };
                            double minU = Math.Round(pts.Min(p => p.U), 4);
                            double minV = Math.Round(pts.Min(p => p.V), 4);
                            double maxU = Math.Round(pts.Max(p => p.U), 4);
                            double maxV = Math.Round(pts.Max(p => p.V), 4);
                            cropVal = new List<object>
                            {
                                new List<object> { minU, minV },
                                new List<object> { maxU, maxV }
                            };
                        }

                        viewDict = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = viewSyncKey,
                            ["kind"] = viewKind,
                            ["name"] = v.Name ?? string.Empty,
                            ["level"] = lvl.Name ?? string.Empty,
                            ["primary"] = isPrimary,
                            ["parent_view_key"] = null,
                            ["scale"] = (double)v.Scale,
                            ["crop"] = cropVal,
                            ["crop_visible"] = v.CropBoxVisible,
                            ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["unique_id"] = v.UniqueId ?? string.Empty,
                                ["element_id"] = v.Id.Value
                            }
                        };
                    }
                    else if (viewKind == "section" || viewKind == "elevation")
                    {
                        var s2 = ViewCoordProjector.WorldFeetToPlan(
                            frame.StartWorldFt.X, frame.StartWorldFt.Y,
                            ctx.ToFeetFactor, ctx.OriginFeet.X, ctx.OriginFeet.Y, ctx.RotationRad);
                        var e2 = ViewCoordProjector.WorldFeetToPlan(
                            frame.EndWorldFt.X, frame.EndWorldFt.Y,
                            ctx.ToFeetFactor, ctx.OriginFeet.X, ctx.OriginFeet.Y, ctx.RotationRad);

                        double nearIr = 0.0;
                        if (BimBuilder.TryParseSectionFrameJson(vMeta?.FrameJson, out _, out _, out _, out double parsedNear))
                            nearIr = parsedNear;

                        object farVal = null;
                        var farClipParam = v.get_Parameter(BuiltInParameter.VIEWER_BOUND_FAR_CLIPPING);
                        bool farActive = farClipParam != null && farClipParam.AsInteger() != 0;
                        if (farActive)
                        {
                            var lookDir = (-frame.RightUnit.Y, frame.RightUnit.X, 0.0);
                            var vOrig = v.Origin;
                            var farOffParam = v.get_Parameter(BuiltInParameter.VIEWER_BOUND_OFFSET_FAR);
                            if (farOffParam != null && farOffParam.HasValue)
                            {
                                double pulledFar = ViewCoordProjector.ComputePulledFarIr(
                                    frame.StartWorldFt,
                                    lookDir,
                                    (vOrig.X, vOrig.Y, vOrig.Z),
                                    farOffParam.AsDouble(),
                                    ctx.ToFeetFactor);
                                farVal = Math.Round(pulledFar, 4);
                            }
                            else if (v.CropBox != null)
                            {
                                double pulledFar = ViewCoordProjector.ComputePulledFarIr(
                                    frame.StartWorldFt,
                                    lookDir,
                                    (vOrig.X, vOrig.Y, vOrig.Z),
                                    v.CropBox.Max.Z - v.CropBox.Min.Z,
                                    ctx.ToFeetFactor);
                                farVal = Math.Round(pulledFar, 4);
                            }
                        }

                        object zRangeVal = null;
                        if (v.CropBoxActive && v.CropBox != null)
                        {
                            var cb = v.CropBox;
                            var xf = cb.Transform ?? Transform.Identity;
                            var pBot = xf.OfPoint(new XYZ(0, cb.Min.Y, cb.Max.Z));
                            var pTop = xf.OfPoint(new XYZ(0, cb.Max.Y, cb.Max.Z));
                            double zMin = Math.Round((pBot.Z - ctx.OriginFeet.Z) / ctx.ToFeetFactor, 4);
                            double zMax = Math.Round((pTop.Z - ctx.OriginFeet.Z) / ctx.ToFeetFactor, 4);
                            zRangeVal = new List<object> { Math.Min(zMin, zMax), Math.Max(zMin, zMax) };
                        }

                        string detNum = ViewCoordProjector.NormalizePulledViewDetailNumber(
                            v.get_Parameter(BuiltInParameter.VIEWER_DETAIL_NUMBER)?.AsString());
                        viewDict = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = viewSyncKey,
                            ["kind"] = viewKind,
                            ["name"] = v.Name ?? string.Empty,
                            ["number"] = detNum,
                            ["line"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["start"] = new List<object> { Math.Round(s2.U, 4), Math.Round(s2.V, 4) },
                                ["end"] = new List<object> { Math.Round(e2.U, 4), Math.Round(e2.V, 4) }
                            },
                            ["near"] = Math.Round(nearIr, 4),
                            ["far"] = farVal,
                            ["z_range"] = zRangeVal,
                            ["scale"] = (double)v.Scale,
                            ["crop_visible"] = v.CropBoxVisible,
                            ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["unique_id"] = v.UniqueId ?? string.Empty,
                                ["element_id"] = v.Id.Value
                            }
                        };
                        if (viewKind == "elevation")
                        {
                            elevationMarkersByViewId.TryGetValue(v.Id.Value, out var elevMarker);
                            var (pulledMark, pulledHostKey) = ExtractPulledElevationMarkAndHost(
                                doc,
                                vMeta?.FrameJson,
                                elevMarker,
                                planViews,
                                pulledViewSyncKeysById,
                                ctx);
                            viewDict["mark"] = pulledMark;
                            viewDict["host_view_key"] = pulledHostKey;
                        }
                    }
                    else if (viewKind == "detail")
                    {
                        string parentSyncKey = null;
                        DrawingViewFrame parentFrame = null;

                        try
                        {
                            var pid = v.GetCalloutParentId();
                            if (pid != null && pid != ElementId.InvalidElementId &&
                                pulledViewSyncKeysById.TryGetValue(pid.Value, out string psk) &&
                                pulledViewFramesById.TryGetValue(pid.Value, out var pf))
                            {
                                parentSyncKey = psk;
                                parentFrame = pf;
                            }
                        }
                        catch { }

                        if (parentFrame == null)
                        {
                            string storedParentKey = BimBuilder.TryReadFrameJsonString(vMeta?.FrameJson, "parent_view_key");
                            if (!string.IsNullOrWhiteSpace(storedParentKey) &&
                                pulledViewFramesByKey.TryGetValue(storedParentKey.Trim(), out var pfByKey))
                            {
                                parentSyncKey = storedParentKey.Trim();
                                parentFrame = pfByKey;
                            }
                        }

                        if (string.IsNullOrEmpty(parentSyncKey) || parentFrame == null || v.CropBox == null)
                        {
                            skippedUnsupportedViews++;
                            hadSkipped = true;
                            continue;
                        }

                        // Align pulled detail frame with parent's coordinate convention
                        if (parentFrame.IsSectionLike)
                        {
                            frame.DetailCoordMode = "section";
                            frame.StartWorldFt = parentFrame.StartWorldFt;
                            frame.EndWorldFt = parentFrame.EndWorldFt;
                            frame.RightUnit = parentFrame.RightUnit;
                        }
                        else
                        {
                            frame.DetailCoordMode = "plan";
                            frame.LevelElevFt = parentFrame.LevelElevFt;
                        }

                        var cb = v.CropBox;
                        var xf = cb.Transform ?? Transform.Identity;
                        var corners = new[]
                        {
                            parentFrame.UnprojectPoint(xf.OfPoint(new XYZ(cb.Min.X, cb.Min.Y, cb.Max.Z)), ctx),
                            parentFrame.UnprojectPoint(xf.OfPoint(new XYZ(cb.Max.X, cb.Min.Y, cb.Max.Z)), ctx),
                            parentFrame.UnprojectPoint(xf.OfPoint(new XYZ(cb.Max.X, cb.Max.Y, cb.Max.Z)), ctx),
                            parentFrame.UnprojectPoint(xf.OfPoint(new XYZ(cb.Min.X, cb.Max.Y, cb.Max.Z)), ctx)
                        };
                        double minU = Math.Round(corners.Min(p => p.U), 4);
                        double minV = Math.Round(corners.Min(p => p.V), 4);
                        double maxU = Math.Round(corners.Max(p => p.U), 4);
                        double maxV = Math.Round(corners.Max(p => p.V), 4);
                        if (maxU - minU <= 1e-4 || maxV - minV <= 1e-4)
                        {
                            skippedUnsupportedViews++;
                            hadSkipped = true;
                            continue;
                        }

                        string detNum = ViewCoordProjector.NormalizePulledViewDetailNumber(
                            v.get_Parameter(BuiltInParameter.VIEWER_DETAIL_NUMBER)?.AsString());
                        viewDict = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = viewSyncKey,
                            ["kind"] = "detail",
                            ["name"] = v.Name ?? string.Empty,
                            ["number"] = detNum,
                            ["parent_view_key"] = parentSyncKey,
                            ["region"] = new List<object>
                            {
                                new List<object> { minU, minV },
                                new List<object> { maxU, maxV }
                            },
                            ["mark"] = null,
                            ["scale"] = (double)Math.Max(1, v.Scale),
                            ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["unique_id"] = v.UniqueId ?? string.Empty,
                                ["element_id"] = v.Id.Value
                            }
                        };
                    }
                    else if (viewKind == "drafting")
                    {
                        viewDict = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = viewSyncKey,
                            ["kind"] = "drafting",
                            ["name"] = v.Name ?? string.Empty,
                            ["scale"] = (double)Math.Max(1, v.Scale),
                            ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["unique_id"] = v.UniqueId ?? string.Empty,
                                ["element_id"] = v.Id.Value
                            }
                        };
                    }
                    else if (viewKind == "sheet" && v is ViewSheet sheet)
                    {
                        var placedTb = BimBuilder.FindSheetTitleBlockInstance(doc, sheet);
                        double widthMm = 420.0;
                        double heightMm = 297.0;
                        object titleblockVal = null;

                        if (placedTb != null)
                        {
                            if (placedTb.Symbol != null)
                            {
                                titleblockVal = new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["family_name"] = placedTb.Symbol.FamilyName ?? string.Empty,
                                    ["type_name"] = placedTb.Symbol.Name ?? string.Empty
                                };
                            }

                            var bb = placedTb.get_BoundingBox(sheet);
                            if (bb != null)
                            {
                                double w = (bb.Max.X - bb.Min.X) * ViewCoordProjector.MmPerFoot;
                                double h = (bb.Max.Y - bb.Min.Y) * ViewCoordProjector.MmPerFoot;
                                if (w > 1.0 && h > 1.0)
                                {
                                    widthMm = Math.Round(w, 2);
                                    heightMm = Math.Round(h, 2);
                                }
                            }
                            else
                            {
                                var pw = placedTb.get_Parameter(BuiltInParameter.SHEET_WIDTH);
                                var ph = placedTb.get_Parameter(BuiltInParameter.SHEET_HEIGHT);
                                if (pw != null && pw.HasValue && ph != null && ph.HasValue)
                                {
                                    double w = pw.AsDouble() * ViewCoordProjector.MmPerFoot;
                                    double h = ph.AsDouble() * ViewCoordProjector.MmPerFoot;
                                    if (w > 1.0 && h > 1.0)
                                    {
                                        widthMm = Math.Round(w, 2);
                                        heightMm = Math.Round(h, 2);
                                    }
                                }
                            }
                        }

                        var sheetParams = ExtractPulledDrawingParameters(sheet, placedTb, isSheet: true);
                        string inferredSize = ViewCoordProjector.InferStandardPaperSizeName(widthMm, heightMm);
                        string orientation = widthMm >= heightMm ? "landscape" : "portrait";

                        viewDict = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = viewSyncKey,
                            ["kind"] = "sheet",
                            ["number"] = string.IsNullOrWhiteSpace(sheet.SheetNumber) ? "S-001" : sheet.SheetNumber.Trim(),
                            ["name"] = string.IsNullOrWhiteSpace(sheet.Name) ? "Unnamed" : sheet.Name.Trim(),
                            ["size"] = inferredSize,
                            ["orientation"] = orientation,
                            ["width_mm"] = widthMm,
                            ["height_mm"] = heightMm,
                            ["titleblock"] = titleblockVal,
                            ["parameters"] = sheetParams,
                            ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["unique_id"] = sheet.UniqueId ?? string.Empty,
                                ["element_id"] = sheet.Id.Value
                            }
                        };
                    }
                }
                catch (Exception ex)
                {
                    RecordPullElementSkippedWarning(outDiagnostics, v, $"drawing_view_{viewKind}", ex);
                    hadSkipped = true;
                    continue;
                }

                if (viewDict == null || frame == null)
                    continue;

                outViews.Add(viewDict);
                pulledViewSyncKeysById[v.Id.Value] = viewSyncKey;
                pulledViewFramesById[v.Id.Value] = frame;
                pulledViewFramesByKey[viewSyncKey] = frame;

                // Pull sheet viewports when this view is a ViewSheet
                if (v is ViewSheet pulledSheet)
                {
                    try
                    {
                        var vpIds = pulledSheet.GetAllViewports();
                        if (vpIds != null)
                        {
                            foreach (var vpId in vpIds)
                            {
                                var vp = doc.GetElement(vpId) as Viewport;
                                if (vp == null || !vp.IsValidObject)
                                    continue;

                                var vpTrack = ElementTracker.TryRead(vp);
                                if (trackedOnly && vpTrack == null)
                                    continue;

                                try
                                {
                                    if (vp.ViewId == null || !pulledViewSyncKeysById.TryGetValue(vp.ViewId.Value, out string placedViewKey))
                                    {
                                        skippedUnsupportedItems++;
                                        hadSkipped = true;
                                        continue;
                                    }

                                    View placedView = doc.GetElement(vp.ViewId) as View;
                                    XYZ regCenterFt = BimBuilder.GetViewportRegistrationCenterSheetFeet(vp, placedView);
                                    var (cxMm, cyMm) = frame.UnprojectPoint(regCenterFt, ctx);
                                    double rotDeg = ViewCoordProjector.ViewportRotationToDegrees(
                                        BimBuilder.FromRevitViewportRotation(vp.Rotation));

                                    object scaleVal = null;
                                    if (placedView != null && placedView.Scale > 0)
                                        scaleVal = (double)placedView.Scale;

                                    object detailNumVal = null;
                                    string rawDetNum = vp.get_Parameter(BuiltInParameter.VIEWPORT_DETAIL_NUMBER)?.AsString();
                                    if (!string.IsNullOrWhiteSpace(rawDetNum) &&
                                        long.TryParse(rawDetNum.Trim(), NumberStyles.None, CultureInfo.InvariantCulture, out long parsedDn) &&
                                        parsedDn >= 0)
                                    {
                                        detailNumVal = parsedDn;
                                    }

                                    object titleVal = null;
                                    string descStr = vp.get_Parameter(BuiltInParameter.VIEW_DESCRIPTION)?.AsString();
                                    if (!string.IsNullOrWhiteSpace(descStr))
                                    {
                                        titleVal = new Dictionary<string, object>(StringComparer.Ordinal)
                                        {
                                            ["visible"] = true,
                                            ["text"] = descStr.Trim()
                                        };
                                    }

                                    string vpKey = !string.IsNullOrEmpty(vpTrack?.SyncKey)
                                        ? vpTrack.SyncKey
                                        : $"revit/viewport/{vp.UniqueId}";

                                    outItems.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["sync_key"] = vpKey,
                                        ["kind"] = "viewport",
                                        ["sheet_key"] = viewSyncKey,
                                        ["view_key"] = placedViewKey,
                                        ["center_mm"] = new List<object> { Math.Round(cxMm, 4), Math.Round(cyMm, 4) },
                                        ["rotation_deg"] = rotDeg,
                                        ["scale"] = scaleVal,
                                        ["detail_number"] = detailNumVal,
                                        ["title"] = titleVal,
                                        ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                                        {
                                            ["unique_id"] = vp.UniqueId ?? string.Empty,
                                            ["element_id"] = vp.Id.Value
                                        }
                                    });
                                }
                                catch (Exception ex)
                                {
                                    RecordPullElementSkippedWarning(outDiagnostics, vp, "drawing_viewport", ex);
                                    hadSkipped = true;
                                }
                            }
                        }

                        // Count non-titleblock schedules placed on sheet as skipped unsupported items cleanly
                        foreach (ScheduleSheetInstance ssi in new FilteredElementCollector(doc, pulledSheet.Id).OfClass(typeof(ScheduleSheetInstance)))
                        {
                            if (ssi != null && ssi.IsValidObject && !ssi.IsTitleblockRevisionSchedule)
                            {
                                skippedUnsupportedItems++;
                                hadSkipped = true;
                            }
                        }
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, pulledSheet, "drawing_sheet_viewports", ex);
                        hadSkipped = true;
                    }
                }

                // Pull view-specific items belonging to this view (plans, sections, elevations, details, drafting, AND sheets)
                var detailCurveEntries = new List<(string SyncKey, DetailCurve Curve)>();
                var tagElements = new List<(Element Elem, TrackRecord Track)>();
                var spotElements = new List<(SpotDimension Spot, TrackRecord Track)>();
                var dimElements = new List<(Dimension Dim, TrackRecord Track)>();
                var symbolElements = new List<(FamilyInstance Inst, TrackRecord Track)>();

                foreach (Element el in new FilteredElementCollector(doc, v.Id).WhereElementIsNotElementType())
                {
                    if (el == null || !el.IsValidObject || el.Id == v.Id)
                        continue;
                    if (!el.ViewSpecific || el.OwnerViewId != v.Id)
                        continue;

                    var eTrack = ElementTracker.TryRead(el);
                    if (trackedOnly && eTrack == null)
                        continue;

                    if (el is TextNote tn)
                    {
                        try
                        {
                            string normText = ViewCoordProjector.NormalizeTextFromRevit(tn.Text);
                            if (string.IsNullOrWhiteSpace(normText))
                                continue;

                            var (ax, ay) = frame.UnprojectPoint(tn.Coord, ctx);
                            var tnt = doc.GetElement(tn.GetTypeId()) as TextNoteType;
                            string rawTypeName = tnt?.Name ?? "Text";
                            string emittedTypeName = rawTypeName;
                            object sizeMmVal = null;

                            if (ViewCoordProjector.TryParseTextSizeVariantName(rawTypeName, out string parsedBase, out double parsedSizeMm))
                            {
                                emittedTypeName = parsedBase;
                                sizeMmVal = Math.Round(parsedSizeMm, 4);
                                if (allTextTypes.TryGetValue(parsedBase, out var baseTnt))
                                    referencedTextTypes[parsedBase] = baseTnt;
                                else if (tnt != null)
                                    referencedTextTypes[emittedTypeName] = tnt;
                            }
                            else if (tnt != null)
                            {
                                referencedTextTypes[emittedTypeName] = tnt;
                            }

                            // Read text note rotation via TextNote.BaseDirection if available
                            double angleDeg = 0.0;
                            var baseDir = tn.BaseDirection;
                            if (baseDir != null && baseDir.GetLength() > 1e-6)
                            {
                                var planeRight = frame.GetPlaneRight(ctx);
                                var planeUp = frame.GetPlaneUp(ctx);
                                double rad = Math.Atan2(baseDir.DotProduct(planeUp), baseDir.DotProduct(planeRight));
                                angleDeg = Math.Round(rad * (180.0 / Math.PI), 4);
                                if (Math.Abs(angleDeg) < 1e-6) angleDeg = 0.0;
                            }

                            object leaderVal = null;
                            var leaders = tn.GetLeaders();
                            if (leaders != null && leaders.Count > 0)
                            {
                                var l0 = leaders[0];
                                var (lx, ly) = frame.UnprojectPoint(l0.End, ctx);
                                string lStyle = l0.LeaderShape == LeaderShape.Arc ? "curved" : "straight";
                                leaderVal = new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["to"] = new List<object> { Math.Round(lx, 4), Math.Round(ly, 4) },
                                    ["style"] = lStyle
                                };
                            }

                            string noteKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                                ? eTrack.SyncKey
                                : $"revit/text_note/{tn.UniqueId}";

                            outItems.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["sync_key"] = noteKey,
                                ["kind"] = "text_note",
                                ["view_key"] = viewSyncKey,
                                ["at"] = new List<object> { Math.Round(ax, 4), Math.Round(ay, 4) },
                                ["text"] = normText,
                                ["type_name"] = emittedTypeName,
                                ["size_mm"] = sizeMmVal,
                                ["angle_deg"] = angleDeg,
                                ["leader"] = leaderVal,
                                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["unique_id"] = tn.UniqueId ?? string.Empty,
                                    ["element_id"] = tn.Id.Value
                                }
                            });
                        }
                        catch (Exception ex)
                        {
                            RecordPullElementSkippedWarning(outDiagnostics, el, "drawing_text_note", ex);
                            hadSkipped = true;
                        }
                    }
                    else if (el is DetailCurve dc)
                    {
                        string dcKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                            ? eTrack.SyncKey
                            : $"revit/detail_line/{dc.UniqueId}";
                        detailCurveEntries.Add((dcKey, dc));
                    }
                    else if (el is FilledRegion fr)
                    {
                        try
                        {
                            var boundaries = fr.GetBoundaries();
                            if (boundaries == null || boundaries.Count == 0)
                                continue;

                            var loopsOut = new List<object>();
                            foreach (CurveLoop loop in boundaries)
                            {
                                var loopCurves = new List<object>();
                                foreach (Curve c in loop)
                                {
                                    var c2 = BimBuilder.UnprojectCurveTo2D(c, frame, ctx);
                                    if (c2 != null)
                                        loopCurves.Add(c2);
                                }
                                if (loopCurves.Count > 0)
                                    loopsOut.Add(loopCurves);
                            }
                            if (loopsOut.Count == 0)
                                continue;

                            var frType = doc.GetElement(fr.GetTypeId()) as FilledRegionType;
                            string frTypeName = frType?.Name ?? "Filled Region";
                            if (frType != null)
                                referencedFillRegionTypes[frTypeName] = frType;

                            string frKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                                ? eTrack.SyncKey
                                : $"revit/filled_region/{fr.UniqueId}";

                            string boundaryStyleName = ResolvePulledFilledRegionBoundaryStyle(doc, fr, out var boundaryStyleCat);
                            if (!string.IsNullOrEmpty(boundaryStyleName))
                            {
                                if (boundaryStyleCat == null)
                                    allLineStyleCats.TryGetValue(boundaryStyleName, out boundaryStyleCat);
                                if (!referencedLineStyles.ContainsKey(boundaryStyleName) || referencedLineStyles[boundaryStyleName] == null)
                                    referencedLineStyles[boundaryStyleName] = boundaryStyleCat;
                            }

                            outItems.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["sync_key"] = frKey,
                                ["kind"] = "filled_region",
                                ["view_key"] = viewSyncKey,
                                ["type_name"] = frTypeName,
                                ["boundary_style"] = boundaryStyleName,
                                ["loops"] = loopsOut,
                                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["unique_id"] = fr.UniqueId ?? string.Empty,
                                    ["element_id"] = fr.Id.Value
                                }
                            });
                        }
                        catch (Exception ex)
                        {
                            RecordPullElementSkippedWarning(outDiagnostics, el, "drawing_filled_region", ex);
                            hadSkipped = true;
                        }
                    }
                    else if (el is RevisionCloud rc)
                    {
                        try
                        {
                            var sketchCurves = rc.GetSketchCurves();
                            if (sketchCurves == null || sketchCurves.Count == 0)
                                continue;

                            var curvesOut = new List<object>();
                            foreach (Curve c in sketchCurves)
                            {
                                var c2 = BimBuilder.UnprojectCurveTo2D(c, frame, ctx);
                                if (c2 != null)
                                    curvesOut.Add(c2);
                            }
                            if (curvesOut.Count == 0)
                                continue;

                            var revEl = doc.GetElement(rc.RevisionId) as Revision;
                            string rcKey = !string.IsNullOrEmpty(eTrack?.SyncKey)
                                ? eTrack.SyncKey
                                : $"revit/revision_cloud/{rc.UniqueId}";

                            string rcStyleName = ResolvePulledRevisionCloudStyle(doc, v, rc, allLineStyleCats, out var rcStyleCat);
                            if (rcStyleCat == null)
                                allLineStyleCats.TryGetValue(rcStyleName, out rcStyleCat);
                            if (!referencedLineStyles.ContainsKey(rcStyleName) || referencedLineStyles[rcStyleName] == null)
                                referencedLineStyles[rcStyleName] = rcStyleCat;

                            int rcViewScale = v is ViewSheet ? 1 : Math.Max(1, v.Scale);
                            double rcArcLengthMm = revCloudSpacingPaperFt.HasValue
                                ? ViewCoordProjector.PaperFeetToModelMm(revCloudSpacingPaperFt.Value, rcViewScale)
                                : 400.0;
                            double rcArcLengthIr = v is ViewSheet
                                ? Math.Round(rcArcLengthMm, 4)
                                : Math.Round(rcArcLengthMm * ViewCoordProjector.FeetPerMm / ctx.ToFeetFactor, 4);

                            outItems.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["sync_key"] = rcKey,
                                ["kind"] = "revision_cloud",
                                ["view_key"] = viewSyncKey,
                                ["style"] = rcStyleName,
                                ["curves"] = curvesOut,
                                ["arc_length"] = rcArcLengthIr,
                                ["revision"] = string.IsNullOrWhiteSpace(revEl?.Description) ? null : revEl.Description.Trim(),
                                ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["unique_id"] = rc.UniqueId ?? string.Empty,
                                    ["element_id"] = rc.Id.Value
                                }
                            });
                        }
                        catch (Exception ex)
                        {
                            RecordPullElementSkippedWarning(outDiagnostics, el, "drawing_revision_cloud", ex);
                            hadSkipped = true;
                        }
                    }
                    else if (el is FamilyInstance symInst &&
                             symInst.Category != null &&
                             symInst.Category.Id.Value == (long)BuiltInCategory.OST_GenericAnnotation)
                    {
                        symbolElements.Add((symInst, eTrack));
                    }
                    else if (el is IndependentTag || el is RoomTag || el is AreaTag)
                    {
                        tagElements.Add((el, eTrack));
                    }
                    else if (el is SpotDimension spot)
                    {
                        spotElements.Add((spot, eTrack));
                    }
                    else if (el is Dimension dim)
                    {
                        dimElements.Add((dim, eTrack));
                    }
                }

                // Pull generic annotation symbols (OST_GenericAnnotation)
                foreach (var (symInst, eTrack) in symbolElements)
                {
                    try
                    {
                        var pulledSym = PullDrawingAnnotationSymbol(symInst, eTrack, viewSyncKey, frame, ctx);
                        if (pulledSym != null)
                            outItems.Add(pulledSym);
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, symInst, "drawing_annotation_symbol", ex);
                        hadSkipped = true;
                    }
                }

                // Regroup DetailCurves by base sync_key in index order (and map each DetailCurve ID -> base key for dimensions)
                var detailCurveSyncKeyById = new Dictionary<long, string>();
                foreach (var (baseKey, segs) in ViewCoordProjector.GroupSubKeyItems(detailCurveEntries))
                {
                    try
                    {
                        var curvesOut = new List<object>();
                        string styleName = "Thin Lines";
                        Category styleCat = null;

                        foreach (var dc in segs)
                        {
                            detailCurveSyncKeyById[dc.Id.Value] = baseKey;
                            var c2 = BimBuilder.UnprojectCurveTo2D(dc.GeometryCurve, frame, ctx);
                            if (c2 != null)
                                curvesOut.Add(c2);
                            if (styleCat == null && dc.LineStyle is GraphicsStyle gs && gs.GraphicsStyleCategory != null)
                            {
                                styleCat = gs.GraphicsStyleCategory;
                                styleName = styleCat.Name;
                            }
                        }

                        if (curvesOut.Count == 0)
                            continue;

                        if (styleCat == null)
                            allLineStyleCats.TryGetValue(styleName, out styleCat);
                        if (!referencedLineStyles.ContainsKey(styleName) || referencedLineStyles[styleName] == null)
                            referencedLineStyles[styleName] = styleCat;

                        var first = segs[0];
                        outItems.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = baseKey,
                            ["kind"] = "detail_line",
                            ["view_key"] = viewSyncKey,
                            ["style"] = styleName,
                            ["curves"] = curvesOut,
                            ["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["unique_id"] = first.UniqueId ?? string.Empty,
                                ["element_id"] = first.Id.Value
                            }
                        });
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, segs.FirstOrDefault(), "drawing_detail_line", ex);
                        hadSkipped = true;
                    }
                }

                // Pull tags (IndependentTag, RoomTag, AreaTag)
                foreach (var (tagEl, eTrack) in tagElements)
                {
                    try
                    {
                        var pulledTag = PullDrawingTag(doc, tagEl, eTrack, viewSyncKey, frame, ctx, pulledElementSyncKeys, detailCurveSyncKeyById);
                        if (pulledTag != null)
                            outItems.Add(pulledTag);
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, tagEl, "drawing_tag", ex);
                        hadSkipped = true;
                    }
                }

                // Pull spot dimensions (elevation, coordinate, slope)
                foreach (var (spot, eTrack) in spotElements)
                {
                    try
                    {
                        var pulledSpot = PullDrawingSpot(doc, spot, eTrack, viewSyncKey, frame, ctx, pulledElementSyncKeys, detailCurveSyncKeyById);
                        if (pulledSpot != null)
                            outItems.Add(pulledSpot);
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, spot, "drawing_spot", ex);
                        hadSkipped = true;
                    }
                }

                // Pull linear/aligned dimensions (skipping sketch/internal/unowned dims; counting angular/radial/diameter/arc_length as unsupported)
                foreach (var (dim, eTrack) in dimElements)
                {
                    try
                    {
                        var dimPullResult = PullDrawingDimension(
                            doc, dim, eTrack, viewSyncKey, frame, ctx, pulledElementSyncKeys, detailCurveSyncKeyById,
                            out bool isUnsupportedShape);
                        if (isUnsupportedShape)
                        {
                            skippedUnsupportedItems++;
                            hadSkipped = true;
                        }
                        else if (dimPullResult != null)
                        {
                            outItems.Add(dimPullResult);
                        }
                    }
                    catch (Exception ex)
                    {
                        RecordPullElementSkippedWarning(outDiagnostics, dim, "drawing_dimension", ex);
                        hadSkipped = true;
                    }
                }
            }

            // Collect referenced annotation_types[] (plus transitive line_pattern and fill_pattern dependencies)
            CollectPulledAnnotationTypes(
                doc,
                referencedTextTypes,
                referencedLineStyles,
                referencedFillRegionTypes,
                outAnnotationTypes);

            if (skippedUnsupportedViews > 0 || skippedUnsupportedItems > 0)
            {
                outDiagnostics?.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["filter"] = "revit-daemon-pull",
                    ["level"] = "info",
                    ["code"] = "DRAWING_PULL_PARTIAL",
                    ["message"] = $"Skipped {skippedUnsupportedViews} unsupported view(s) and {skippedUnsupportedItems} unsupported annotation item(s) during drawing pull; drawings.complete set to false."
                });
            }

            drawingsComplete = !trackedOnly && !hasCategoryFilter && !hadSkipped;
        }

        internal static (List<object> MarkIr, string HostViewKey) ExtractPulledElevationMetaFromFrameJson(
            string frameJson,
            IReadOnlyDictionary<long, string> pulledViewSyncKeysById,
            double toFeetFactor,
            double originXFt,
            double originYFt,
            double rotationRad)
        {
            List<object> markIr = null;
            if (BimBuilder.TryReadFrameJsonPoint2(frameJson, "mark_ft", out double mxFt, out double myFt))
            {
                var (u, v) = ViewCoordProjector.WorldFeetToPlan(mxFt, myFt, toFeetFactor, originXFt, originYFt, rotationRad);
                markIr = new List<object> { Math.Round(u, 4), Math.Round(v, 4) };
            }

            string hostKey = BimBuilder.TryReadFrameJsonString(frameJson, "host_view_key");
            if (string.IsNullOrWhiteSpace(hostKey))
            {
                hostKey = null;
                if (pulledViewSyncKeysById != null &&
                    BimBuilder.TryReadFrameJsonLong(frameJson, "host_view_id", out long hostId) &&
                    pulledViewSyncKeysById.TryGetValue(hostId, out string resolvedById) &&
                    !string.IsNullOrWhiteSpace(resolvedById))
                {
                    hostKey = resolvedById;
                }
            }
            else
            {
                hostKey = hostKey.Trim();
            }

            return (markIr, hostKey);
        }

        private static (object MarkVal, string HostViewKey) ExtractPulledElevationMarkAndHost(
            Document doc,
            string frameJson,
            ElevationMarker elevMarker,
            List<(View View, string Kind)> planViews,
            Dictionary<long, string> pulledViewSyncKeysById,
            CoordContext ctx)
        {
            var (markIr, hostKey) = ExtractPulledElevationMetaFromFrameJson(
                frameJson,
                pulledViewSyncKeysById,
                ctx.ToFeetFactor,
                ctx.OriginFeet.X,
                ctx.OriginFeet.Y,
                ctx.RotationRad);

            if (elevMarker == null && BimBuilder.TryReadFrameJsonLong(frameJson, "marker_id", out long storedMarkerId) && storedMarkerId > 0)
            {
                elevMarker = doc.GetElement(new ElementId(storedMarkerId)) as ElevationMarker;
            }

            ViewPlan hostPlan = null;
            if (elevMarker != null && elevMarker.IsValidObject)
            {
                if (string.IsNullOrEmpty(hostKey) && planViews != null)
                {
                    if (elevMarker.OwnerViewId != null && elevMarker.OwnerViewId != ElementId.InvalidElementId &&
                        pulledViewSyncKeysById.TryGetValue(elevMarker.OwnerViewId.Value, out string ownerKey))
                    {
                        hostKey = ownerKey;
                        hostPlan = doc.GetElement(elevMarker.OwnerViewId) as ViewPlan;
                    }
                    else
                    {
                        foreach (var (pv, _) in planViews)
                        {
                            if (!(pv is ViewPlan vp) || !vp.IsValidObject) continue;
                            if (!pulledViewSyncKeysById.TryGetValue(vp.Id.Value, out string pKey)) continue;
                            try
                            {
                                bool presentInView = new FilteredElementCollector(doc, vp.Id)
                                    .OfClass(typeof(ElevationMarker))
                                    .Any(m => m.Id == elevMarker.Id);
                                if (presentInView)
                                {
                                    hostKey = pKey;
                                    hostPlan = vp;
                                    break;
                                }
                            }
                            catch { }
                        }
                    }
                }

                if (markIr == null)
                {
                    XYZ mPt = null;
                    if (elevMarker.Location is LocationPoint mlp)
                    {
                        mPt = mlp.Point;
                    }
                    else
                    {
                        View bbView = hostPlan ?? planViews?.Select(p => p.View).FirstOrDefault(pv => pv != null && pv.IsValidObject);
                        BoundingBoxXYZ mbb = null;
                        if (bbView != null)
                        {
                            try { mbb = elevMarker.get_BoundingBox(bbView); } catch { }
                        }
                        if (mbb == null)
                        {
                            try { mbb = elevMarker.get_BoundingBox(null); } catch { }
                        }
                        if (mbb != null && mbb.Min != null && mbb.Max != null)
                            mPt = 0.5 * (mbb.Min + mbb.Max);
                    }

                    if (mPt != null)
                    {
                        var (u, v) = ViewCoordProjector.WorldFeetToPlan(
                            mPt.X, mPt.Y, ctx.ToFeetFactor, ctx.OriginFeet.X, ctx.OriginFeet.Y, ctx.RotationRad);
                        markIr = new List<object> { Math.Round(u, 4), Math.Round(v, 4) };
                    }
                }
            }

            return (markIr, hostKey);
        }
    }
}
