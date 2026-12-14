using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.UI;

namespace Bimpipe.RevitDaemon
{
    /// <summary>
    /// Captures crisp PNG screenshots of Revit views (auto-configured isometric 3D view with optional
    /// tight SectionBox around tracked/specified sync_keys, or the active/named view without modifying the document).
    /// </summary>
    internal static class ViewCapturer
    {
        private const string DefaultInspectViewName = "Bimpipe_Inspect_3D";

        public static Dictionary<string, object> Capture(
            UIApplication uiapp,
            Dictionary<string, object> paramObj,
            List<Dictionary<string, object>> warnings)
        {
            var uiDoc = uiapp.ActiveUIDocument;
            var doc = uiDoc?.Document;
            if (doc == null)
                throw new InvalidOperationException("No active Revit document is open.");

            string outPath = JsonCodec.GetString(paramObj, "out_path", string.Empty);
            if (string.IsNullOrWhiteSpace(outPath))
                throw new ArgumentException("'out_path' is required for capture_views.");

            string viewMode = (JsonCodec.GetString(paramObj, "view_mode", "iso3d") ?? "iso3d").Trim().ToLowerInvariant();
            string requestedViewName = JsonCodec.GetString(paramObj, "view_name", string.Empty);
            string displayStyleStr = (JsonCodec.GetString(paramObj, "display_style", "shaded") ?? "shaded").Trim().ToLowerInvariant();
            string detailLevelStr = (JsonCodec.GetString(paramObj, "detail_level", "fine") ?? "fine").Trim().ToLowerInvariant();
            int widthPx = Math.Max(320, Math.Min(4096, JsonCodec.GetInt(paramObj, "width_px", 1600)));
            bool trackedOnlyBox = JsonCodec.GetBool(paramObj, "tracked_only_box", true);
            bool useSectionBox = JsonCodec.GetBool(paramObj, "section_box", true);
            double paddingMm = GetDouble(paramObj, "padding_mm", 1500.0);
            var syncKeys = GetStringList(paramObj, "sync_keys");

            View targetView;
            bool sectionBoxApplied = false;
            int framedCount = 0;

            if (viewMode == "active")
            {
                targetView = uiDoc.ActiveView;
                if (targetView == null)
                    throw new InvalidOperationException("Active Revit document has no active view.");
            }
            else if (viewMode == "named")
            {
                if (string.IsNullOrWhiteSpace(requestedViewName))
                    throw new ArgumentException("'view_name' is required when view_mode='named'.");
                targetView = FindViewByName(doc, requestedViewName);
                if (targetView == null)
                    throw new InvalidOperationException($"View '{requestedViewName}' was not found in '{doc.Title}'.");
            }
            else
            {
                // Auto-create or reuse a dedicated non-perspective 3D inspection view
                string inspectName = string.IsNullOrWhiteSpace(requestedViewName)
                    ? DefaultInspectViewName
                    : requestedViewName.Trim();

                var style = ParseDisplayStyle(displayStyleStr);
                var detail = ParseDetailLevel(detailLevelStr);

                var targetElements = ResolveFramingElements(doc, syncKeys, trackedOnlyBox);
                BoundingBoxXYZ rawBox = ComputeCombinedBoundingBox(targetElements, out framedCount);

                using (var tx = new Transaction(doc, "bimpipe: configure inspect 3D view"))
                {
                    tx.Start();

                    View3D view3d = FindInspect3DView(doc, inspectName);
                    if (view3d == null)
                    {
                        var vft = new FilteredElementCollector(doc)
                            .OfClass(typeof(ViewFamilyType))
                            .Cast<ViewFamilyType>()
                            .FirstOrDefault(x => x.ViewFamily == ViewFamily.ThreeDimensional);

                        if (vft == null)
                            throw new InvalidOperationException("No 3D ViewFamilyType found in document.");

                        view3d = View3D.CreateIsometric(doc, vft.Id);
                        TrySetViewName(view3d, inspectName);
                    }

                    // Detach view template if any, so display style and section box apply reliably
                    if (view3d.ViewTemplateId != ElementId.InvalidElementId)
                    {
                        try { view3d.ViewTemplateId = ElementId.InvalidElementId; } catch { }
                    }

                    try { view3d.DisplayStyle = style; } catch { }
                    try { view3d.DetailLevel = detail; } catch { }

                    // Hide the blue Section Box wireframe cage itself for clean screenshots
                    try
                    {
                        var secBoxCatId = new ElementId(BuiltInCategory.OST_SectionBox);
                        if (view3d.CanCategoryBeHidden(secBoxCatId))
                            view3d.SetCategoryHidden(secBoxCatId, true);
                    }
                    catch { }

                    XYZ center = XYZ.Zero;
                    double diagFt = 40.0;

                    if (rawBox != null)
                    {
                        center = new XYZ(
                            0.5 * (rawBox.Min.X + rawBox.Max.X),
                            0.5 * (rawBox.Min.Y + rawBox.Max.Y),
                            0.5 * (rawBox.Min.Z + rawBox.Max.Z));
                        diagFt = Math.Max(15.0, rawBox.Max.DistanceTo(rawBox.Min));

                        if (useSectionBox)
                        {
                            double padFt = UnitUtils.ConvertToInternalUnits(Math.Max(100.0, paddingMm), UnitTypeId.Millimeters);
                            double bottomPadFt = Math.Min(padFt, 3.0);
                            var secBox = new BoundingBoxXYZ
                            {
                                Min = new XYZ(rawBox.Min.X - padFt, rawBox.Min.Y - padFt, rawBox.Min.Z - bottomPadFt),
                                Max = new XYZ(rawBox.Max.X + padFt, rawBox.Max.Y + padFt, rawBox.Max.Z + padFt)
                            };
                            view3d.SetSectionBox(secBox);
                            view3d.IsSectionBoxActive = true;
                            sectionBoxApplied = true;
                        }
                        else
                        {
                            view3d.IsSectionBoxActive = false;
                        }
                    }
                    else
                    {
                        view3d.IsSectionBoxActive = false;
                    }

                    var orient = BuildOrientation(viewMode, center, diagFt);
                    view3d.SetOrientation(orient);

                    doc.Regenerate();
                    tx.Commit();
                    targetView = view3d;
                }
            }

            // Export PNG into an isolated temp folder because Revit appends " - 3D View - <name>.png"
            string fullOutPath = Path.GetFullPath(outPath);
            string outDir = Path.GetDirectoryName(fullOutPath);
            if (!string.IsNullOrEmpty(outDir))
                Directory.CreateDirectory(outDir);

            string tempDir = Path.Combine(Path.GetTempPath(), "bimpipe_cap_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(tempDir);

            try
            {
                string tempPrefix = Path.Combine(tempDir, "capture");
                var opts = new ImageExportOptions
                {
                    FilePath = tempPrefix,
                    ExportRange = ExportRange.SetOfViews,
                    ZoomType = ZoomFitType.FitToPage,
                    FitDirection = FitDirectionType.Horizontal,
                    PixelSize = widthPx,
                    ImageResolution = ImageResolution.DPI_150,
                    HLRandWFViewsFileType = ImageFileType.PNG,
                    ShadowViewsFileType = ImageFileType.PNG,
                    ShouldCreateWebSite = false
                };
                opts.SetViewsAndSheets(new List<ElementId> { targetView.Id });

                doc.ExportImage(opts);

                var produced = Directory.GetFiles(tempDir, "*.png")
                    .OrderByDescending(f => new FileInfo(f).Length)
                    .FirstOrDefault();

                if (string.IsNullOrEmpty(produced) || !File.Exists(produced))
                    throw new InvalidOperationException($"Revit ExportImage did not produce a PNG for view '{targetView.Name}'.");

                File.Copy(produced, fullOutPath, overwrite: true);
            }
            finally
            {
                try { Directory.Delete(tempDir, recursive: true); } catch { }
            }

            var fi = new FileInfo(fullOutPath);
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["path"] = fullOutPath,
                ["document"] = doc.Title ?? string.Empty,
                ["view_id"] = targetView.Id.Value,
                ["view_name"] = targetView.Name ?? string.Empty,
                ["view_type"] = targetView.ViewType.ToString(),
                ["view_mode"] = viewMode,
                ["display_style"] = targetView.DisplayStyle.ToString(),
                ["width_px"] = widthPx,
                ["file_size_bytes"] = fi.Exists ? fi.Length : 0L,
                ["section_box_applied"] = sectionBoxApplied,
                ["framed_elements_count"] = framedCount
            };
        }

        private static View FindViewByName(Document doc, string name)
        {
            return new FilteredElementCollector(doc)
                .OfClass(typeof(View))
                .Cast<View>()
                .FirstOrDefault(v => !v.IsTemplate && string.Equals(v.Name, name, StringComparison.OrdinalIgnoreCase));
        }

        private static View3D FindInspect3DView(Document doc, string name)
        {
            return new FilteredElementCollector(doc)
                .OfClass(typeof(View3D))
                .Cast<View3D>()
                .FirstOrDefault(v => !v.IsTemplate && !v.IsPerspective &&
                                     string.Equals(v.Name, name, StringComparison.OrdinalIgnoreCase));
        }

        private static void TrySetViewName(View3D view, string desired)
        {
            try
            {
                view.Name = desired;
            }
            catch
            {
                try { view.Name = desired + "_" + DateTime.UtcNow.ToString("HHmmss"); } catch { }
            }
        }

        private static List<Element> ResolveFramingElements(Document doc, List<string> syncKeys, bool trackedOnly)
        {
            var result = new List<Element>();
            var tracked = ElementTracker.ScanTrackedElements(doc);

            if (syncKeys.Count > 0)
            {
                foreach (var key in syncKeys)
                {
                    if (tracked.TryGetValue(key, out var rec) && rec.Element != null)
                        result.Add(rec.Element);
                }
                if (result.Count > 0)
                    return result;
            }

            if (trackedOnly && tracked.Count > 0)
            {
                foreach (var rec in tracked.Values)
                {
                    if (rec.Element != null)
                        result.Add(rec.Element);
                }
                if (result.Count > 0)
                    return result;
            }

            // Fallback: all physical 3D model elements in the document
            var collector = new FilteredElementCollector(doc)
                .WhereElementIsNotElementType()
                .WhereElementIsViewIndependent();

            foreach (var el in collector)
            {
                if (el == null || el.Category == null) continue;
                if (el.Category.CategoryType != CategoryType.Model) continue;
                if (el is Level || el is Grid) continue;
                result.Add(el);
            }

            return result;
        }

        private static BoundingBoxXYZ ComputeCombinedBoundingBox(List<Element> elements, out int count)
        {
            count = 0;
            double minX = double.PositiveInfinity, minY = double.PositiveInfinity, minZ = double.PositiveInfinity;
            double maxX = double.NegativeInfinity, maxY = double.NegativeInfinity, maxZ = double.NegativeInfinity;

            foreach (var el in elements)
            {
                if (el == null || el is Level || el is Grid) continue;
                BoundingBoxXYZ bb = null;
                try { bb = el.get_BoundingBox(null); } catch { }
                if (bb == null || bb.Min == null || bb.Max == null) continue;
                if (double.IsNaN(bb.Min.X) || double.IsInfinity(bb.Min.X)) continue;
                if (bb.Max.DistanceTo(bb.Min) < 1e-6) continue;

                minX = Math.Min(minX, bb.Min.X);
                minY = Math.Min(minY, bb.Min.Y);
                minZ = Math.Min(minZ, bb.Min.Z);
                maxX = Math.Max(maxX, bb.Max.X);
                maxY = Math.Max(maxY, bb.Max.Y);
                maxZ = Math.Max(maxZ, bb.Max.Z);
                count++;
            }

            if (count == 0 || double.IsInfinity(minX))
                return null;

            return new BoundingBoxXYZ
            {
                Min = new XYZ(minX, minY, minZ),
                Max = new XYZ(maxX, maxY, maxZ)
            };
        }

        private static ViewOrientation3D BuildOrientation(string viewMode, XYZ center, double diagFt)
        {
            double dist = Math.Max(30.0, diagFt * 2.2);
            XYZ offsetDir;

            switch (viewMode)
            {
                case "iso3d_ne":
                    offsetDir = new XYZ(1.0, 1.0, 0.78).Normalize();
                    break;
                case "iso3d_sw":
                    offsetDir = new XYZ(-1.0, -1.0, 0.78).Normalize();
                    break;
                case "iso3d_nw":
                    offsetDir = new XYZ(-1.0, 1.0, 0.78).Normalize();
                    break;
                case "top":
                    return new ViewOrientation3D(
                        center + new XYZ(0.0, 0.0, dist),
                        XYZ.BasisY,
                        new XYZ(0.0, 0.0, -1.0));
                case "front":
                case "south":
                    return new ViewOrientation3D(
                        center + new XYZ(0.0, -dist, 0.0),
                        XYZ.BasisZ,
                        XYZ.BasisY);
                case "east":
                case "right":
                    return new ViewOrientation3D(
                        center + new XYZ(dist, 0.0, 0.0),
                        XYZ.BasisZ,
                        new XYZ(-1.0, 0.0, 0.0));
                case "iso3d":
                case "iso3d_se":
                default:
                    // Classic architectural SE isometric view (front-right-above)
                    offsetDir = new XYZ(1.0, -1.0, 0.78).Normalize();
                    break;
            }

            XYZ eye = center + offsetDir * dist;
            XYZ forward = (center - eye).Normalize();
            XYZ right = forward.CrossProduct(XYZ.BasisZ).Normalize();
            XYZ up = right.CrossProduct(forward).Normalize();
            return new ViewOrientation3D(eye, up, forward);
        }

        private static DisplayStyle ParseDisplayStyle(string style)
        {
            switch (style)
            {
                case "hidden_line":
                case "hlr":
                    return DisplayStyle.HLR;
                case "consistent":
                case "flat":
                    return DisplayStyle.FlatColors;
                case "realistic":
                    return DisplayStyle.RealisticWithEdges;
                case "wireframe":
                    return DisplayStyle.Wireframe;
                case "shaded":
                default:
                    return DisplayStyle.ShadingWithEdges;
            }
        }

        private static ViewDetailLevel ParseDetailLevel(string level)
        {
            switch (level)
            {
                case "coarse": return ViewDetailLevel.Coarse;
                case "medium": return ViewDetailLevel.Medium;
                case "fine":
                default: return ViewDetailLevel.Fine;
            }
        }

        private static double GetDouble(Dictionary<string, object> dict, string key, double fallback)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || val == null)
                return fallback;
            try { return Convert.ToDouble(val); }
            catch { return fallback; }
        }

        private static List<string> GetStringList(Dictionary<string, object> dict, string key)
        {
            var list = new List<string>();
            if (dict == null || !dict.TryGetValue(key, out var val) || !(val is IList<object> raw))
                return list;
            foreach (var item in raw)
            {
                var s = Convert.ToString(item);
                if (!string.IsNullOrWhiteSpace(s))
                    list.Add(s.Trim());
            }
            return list;
        }
    }
}
