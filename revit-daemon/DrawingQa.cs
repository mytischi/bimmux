using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed 2D axis-aligned rectangle (in mm) for headless QA geometry math.
    /// Zero RevitAPI.dll dependency.
    /// </summary>
    internal readonly struct Rect2D
    {
        public double MinX { get; }
        public double MinY { get; }
        public double MaxX { get; }
        public double MaxY { get; }

        public Rect2D(double minX, double minY, double maxX, double maxY)
        {
            MinX = Math.Min(minX, maxX);
            MinY = Math.Min(minY, maxY);
            MaxX = Math.Max(minX, maxX);
            MaxY = Math.Max(minY, maxY);
        }

        public double Width => MaxX - MinX;
        public double Height => MaxY - MinY;
        public double Area => Width * Height;

        public List<object> ToJsonBounds()
        {
            return new List<object>
            {
                Math.Round(MinX, 2),
                Math.Round(MinY, 2),
                Math.Round(MaxX, 2),
                Math.Round(MaxY, 2)
            };
        }

        public static double IntersectionArea(Rect2D a, Rect2D b)
        {
            double dx = Math.Min(a.MaxX, b.MaxX) - Math.Max(a.MinX, b.MinX);
            double dy = Math.Min(a.MaxY, b.MaxY) - Math.Max(a.MinY, b.MinY);
            return (dx > 0.0 && dy > 0.0) ? dx * dy : 0.0;
        }

        public static bool IsOutsideBounds(Rect2D rect, Rect2D bounds, double toleranceMm = 0.5)
        {
            return rect.MinX < bounds.MinX - toleranceMm ||
                   rect.MinY < bounds.MinY - toleranceMm ||
                   rect.MaxX > bounds.MaxX + toleranceMm ||
                   rect.MaxY > bounds.MaxY + toleranceMm;
        }

        /// <summary>
        /// Returns <c>true</c> when <paramref name="inner"/> partially intersects <paramref name="crop"/>
        /// (straddling at least one crop boundary edge by more than <paramref name="edgeToleranceMm"/>).
        /// Fully contained or fully outside boxes return <c>false</c>.
        /// </summary>
        public static bool StraddlesRectEdge(Rect2D inner, Rect2D crop, double edgeToleranceMm = 1.0)
        {
            double overlapX = Math.Min(inner.MaxX, crop.MaxX) - Math.Max(inner.MinX, crop.MinX);
            double overlapY = Math.Min(inner.MaxY, crop.MaxY) - Math.Max(inner.MinY, crop.MinY);
            if (overlapX <= edgeToleranceMm || overlapY <= edgeToleranceMm)
                return false;

            bool extendsOutside =
                inner.MinX < crop.MinX - edgeToleranceMm ||
                inner.MaxX > crop.MaxX + edgeToleranceMm ||
                inner.MinY < crop.MinY - edgeToleranceMm ||
                inner.MaxY > crop.MaxY + edgeToleranceMm;
            return extendsOutside;
        }
    }

    internal sealed class QaViewportInfo
    {
        public string SyncKey { get; set; }
        public long ElementId { get; set; }
        public string ViewSyncKey { get; set; }
        public string ViewName { get; set; }
        public string ViewKind { get; set; }
        public Rect2D BoxMm { get; set; }
        public Rect2D? LabelMm { get; set; }
        public bool CropBoxActive { get; set; }
        public bool IsPlanView { get; set; }
    }

    internal sealed class QaSheetInfo
    {
        public string SyncKey { get; set; }
        public long ElementId { get; set; }
        public string SheetNumber { get; set; }
        public string SheetName { get; set; }
        public double WidthMm { get; set; }
        public double HeightMm { get; set; }
        public List<QaViewportInfo> Viewports { get; } = new List<QaViewportInfo>();
    }

    internal sealed class QaAnnotationBoxInfo
    {
        public string SyncKey { get; set; }
        public long ElementId { get; set; }
        public string Kind { get; set; }
        public string Text { get; set; }
        public Rect2D PaperBoxMm { get; set; }
    }

    internal sealed class QaOpeningBoxInfo
    {
        public string SyncKey { get; set; }
        public long ElementId { get; set; }
        public string Category { get; set; }
        public Rect2D ViewLocalBoxMm { get; set; }
    }

    internal sealed class QaTagTextCheckInfo
    {
        public string SyncKey { get; set; }
        public long ElementId { get; set; }
        public string ViewSyncKey { get; set; }
        public string ExpectedText { get; set; }
        public string ActualText { get; set; }
        public string Field { get; set; }
        public string TagFamily { get; set; }
    }

    internal sealed class QaDoorHingeInfo
    {
        public string SyncKey { get; set; }
        public long ElementId { get; set; }
        public string Level { get; set; }
        public string HostWallSyncKey { get; set; }
        public (double XMm, double YMm)? HingeXyMm { get; set; }
        public string HingeSide { get; set; }
    }

    /// <summary>
    /// Pure-managed Revit Drawing QA rules engine (R1–R7) with ZERO RevitAPI.dll dependency
    /// so every layout, collision, crop, tag-drift, and door-hinge rule is unit-tested headlessly.
    /// </summary>
    internal static class DrawingQaEngine
    {
        public const double DefaultViewportOverlapTolMm2 = 1.0;
        public const double DefaultLabelOverlapTolMm2 = 0.5;
        public const double DefaultAnnotationOverlapTolMm2 = 0.5;
        public const double DefaultBoundsTolMm = 0.5;
        public const double DefaultCropEdgeTolMm = 1.0;

        /// <summary>
        /// Converts a Revit <c>Outline</c> (in paper feet) to a sheet-space <see cref="Rect2D"/> (in mm),
        /// rejecting empty (<paramref name="isEmpty"/>), non-finite, inverted (<c>max &lt;= min</c>, e.g.
        /// Revit's ±1e30 sentinel for titleless viewports), or below-threshold spans.
        /// </summary>
        public static bool TryBuildSheetRectFromOutline(
            bool isEmpty,
            double minXFt,
            double minYFt,
            double maxXFt,
            double maxYFt,
            double originXFt,
            double originYFt,
            double minSpanMm,
            out Rect2D rect)
        {
            rect = default;
            if (isEmpty)
                return false;
            if (double.IsNaN(minXFt) || double.IsInfinity(minXFt) ||
                double.IsNaN(minYFt) || double.IsInfinity(minYFt) ||
                double.IsNaN(maxXFt) || double.IsInfinity(maxXFt) ||
                double.IsNaN(maxYFt) || double.IsInfinity(maxYFt))
            {
                return false;
            }
            if (maxXFt <= minXFt || maxYFt <= minYFt)
                return false;

            var minMm = ViewCoordProjector.PaperFeetToSheetMm(minXFt, minYFt, originXFt, originYFt);
            var maxMm = ViewCoordProjector.PaperFeetToSheetMm(maxXFt, maxYFt, originXFt, originYFt);
            double widthMm = maxMm.UMm - minMm.UMm;
            double heightMm = maxMm.VMm - minMm.VMm;
            if (widthMm <= minSpanMm || heightMm <= minSpanMm)
                return false;

            rect = new Rect2D(minMm.UMm, minMm.VMm, maxMm.UMm, maxMm.VMm);
            return true;
        }

        /// <summary>
        /// R1: Validates every viewport on <paramref name="sheet"/> stays inside sheet bounds
        /// <c>[0, 0]..[WidthMm, HeightMm]</c> and no pair of viewports overlaps by more than
        /// <paramref name="overlapToleranceMm2"/> (default 1.0 mm²).
        /// </summary>
        public static List<Dictionary<string, object>> CheckSheetViewportLayout(
            QaSheetInfo sheet,
            double overlapToleranceMm2 = DefaultViewportOverlapTolMm2,
            double boundsToleranceMm = DefaultBoundsTolMm)
        {
            var findings = new List<Dictionary<string, object>>();
            if (sheet == null || sheet.Viewports == null || sheet.Viewports.Count == 0)
                return findings;

            var sheetBounds = new Rect2D(0.0, 0.0, sheet.WidthMm, sheet.HeightMm);
            var vps = sheet.Viewports;

            for (int i = 0; i < vps.Count; i++)
            {
                var vp = vps[i];
                if (vp == null) continue;
                if (Rect2D.IsOutsideBounds(vp.BoxMm, sheetBounds, boundsToleranceMm))
                {
                    findings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "drawing_qa",
                        ["rule"] = "R1",
                        ["severity"] = "error",
                        ["code"] = "DRAWING_QA_VIEWPORT_OUT_OF_SHEET",
                        ["sheet_key"] = sheet.SyncKey ?? string.Empty,
                        ["sheet_number"] = sheet.SheetNumber ?? string.Empty,
                        ["sync_key"] = vp.SyncKey ?? string.Empty,
                        ["view_key"] = vp.ViewSyncKey ?? string.Empty,
                        ["view_name"] = vp.ViewName ?? string.Empty,
                        ["box_mm"] = vp.BoxMm.ToJsonBounds(),
                        ["sheet_size_mm"] = new List<object> { Math.Round(sheet.WidthMm, 2), Math.Round(sheet.HeightMm, 2) },
                        ["message"] = $"Viewport '{vp.SyncKey}' (view '{vp.ViewName}') extends outside sheet '{sheet.SheetNumber}' ({sheet.WidthMm:F0}x{sheet.HeightMm:F0} mm)."
                    });
                }
            }

            for (int i = 0; i < vps.Count; i++)
            {
                var a = vps[i];
                if (a == null) continue;
                for (int j = i + 1; j < vps.Count; j++)
                {
                    var b = vps[j];
                    if (b == null) continue;
                    double area = Rect2D.IntersectionArea(a.BoxMm, b.BoxMm);
                    if (area > overlapToleranceMm2)
                    {
                        findings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "drawing_qa",
                            ["rule"] = "R1",
                            ["severity"] = "error",
                            ["code"] = "DRAWING_QA_VIEWPORT_OVERLAP",
                            ["sheet_key"] = sheet.SyncKey ?? string.Empty,
                            ["sheet_number"] = sheet.SheetNumber ?? string.Empty,
                            ["sync_key"] = a.SyncKey ?? string.Empty,
                            ["other_sync_key"] = b.SyncKey ?? string.Empty,
                            ["overlap_mm2"] = Math.Round(area, 2),
                            ["message"] = $"Viewports '{a.SyncKey}' and '{b.SyncKey}' overlap by {area:F1} mm² on sheet '{sheet.SheetNumber}'."
                        });
                    }
                }
            }

            return findings;
        }

        /// <summary>
        /// R2: Validates viewport title labels stay inside sheet bounds and do not overlap
        /// other viewport labels or neighboring viewports.
        /// </summary>
        public static List<Dictionary<string, object>> CheckSheetViewportLabels(
            QaSheetInfo sheet,
            double overlapToleranceMm2 = DefaultLabelOverlapTolMm2,
            double boundsToleranceMm = DefaultBoundsTolMm)
        {
            var findings = new List<Dictionary<string, object>>();
            if (sheet == null || sheet.Viewports == null || sheet.Viewports.Count == 0)
                return findings;

            var sheetBounds = new Rect2D(0.0, 0.0, sheet.WidthMm, sheet.HeightMm);
            var vps = sheet.Viewports;

            for (int i = 0; i < vps.Count; i++)
            {
                var vp = vps[i];
                if (vp == null || !vp.LabelMm.HasValue) continue;
                var label = vp.LabelMm.Value;
                if (Rect2D.IsOutsideBounds(label, sheetBounds, boundsToleranceMm))
                {
                    findings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "drawing_qa",
                        ["rule"] = "R2",
                        ["severity"] = "error",
                        ["code"] = "DRAWING_QA_LABEL_OUT_OF_SHEET",
                        ["sheet_key"] = sheet.SyncKey ?? string.Empty,
                        ["sheet_number"] = sheet.SheetNumber ?? string.Empty,
                        ["sync_key"] = vp.SyncKey ?? string.Empty,
                        ["view_key"] = vp.ViewSyncKey ?? string.Empty,
                        ["label_mm"] = label.ToJsonBounds(),
                        ["sheet_size_mm"] = new List<object> { Math.Round(sheet.WidthMm, 2), Math.Round(sheet.HeightMm, 2) },
                        ["message"] = $"Viewport title label for '{vp.SyncKey}' extends outside sheet '{sheet.SheetNumber}' ({sheet.WidthMm:F0}x{sheet.HeightMm:F0} mm)."
                    });
                }
            }

            // Label vs Label overlaps
            for (int i = 0; i < vps.Count; i++)
            {
                var a = vps[i];
                if (a == null || !a.LabelMm.HasValue) continue;
                for (int j = i + 1; j < vps.Count; j++)
                {
                    var b = vps[j];
                    if (b == null || !b.LabelMm.HasValue) continue;
                    double area = Rect2D.IntersectionArea(a.LabelMm.Value, b.LabelMm.Value);
                    if (area > overlapToleranceMm2)
                    {
                        findings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "drawing_qa",
                            ["rule"] = "R2",
                            ["severity"] = "warning",
                            ["code"] = "DRAWING_QA_LABEL_OVERLAP",
                            ["target_type"] = "label",
                            ["sheet_key"] = sheet.SyncKey ?? string.Empty,
                            ["sheet_number"] = sheet.SheetNumber ?? string.Empty,
                            ["sync_key"] = a.SyncKey ?? string.Empty,
                            ["other_sync_key"] = b.SyncKey ?? string.Empty,
                            ["overlap_mm2"] = Math.Round(area, 2),
                            ["message"] = $"Viewport labels for '{a.SyncKey}' and '{b.SyncKey}' overlap by {area:F1} mm² on sheet '{sheet.SheetNumber}'."
                        });
                    }
                }
            }

            // Label vs other Viewport boxes
            for (int i = 0; i < vps.Count; i++)
            {
                var a = vps[i];
                if (a == null || !a.LabelMm.HasValue) continue;
                for (int j = 0; j < vps.Count; j++)
                {
                    if (i == j) continue;
                    var b = vps[j];
                    if (b == null) continue;
                    double area = Rect2D.IntersectionArea(a.LabelMm.Value, b.BoxMm);
                    if (area > overlapToleranceMm2)
                    {
                        findings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "drawing_qa",
                            ["rule"] = "R2",
                            ["severity"] = "warning",
                            ["code"] = "DRAWING_QA_LABEL_OVERLAP",
                            ["target_type"] = "viewport",
                            ["sheet_key"] = sheet.SyncKey ?? string.Empty,
                            ["sheet_number"] = sheet.SheetNumber ?? string.Empty,
                            ["sync_key"] = a.SyncKey ?? string.Empty,
                            ["other_sync_key"] = b.SyncKey ?? string.Empty,
                            ["overlap_mm2"] = Math.Round(area, 2),
                            ["message"] = $"Viewport label for '{a.SyncKey}' overlaps viewport '{b.SyncKey}' by {area:F1} mm² on sheet '{sheet.SheetNumber}'."
                        });
                    }
                }
            }

            return findings;
        }

        /// <summary>
        /// R3: Flags any floor plan or ceiling plan placed on a sheet whose <c>CropBoxActive</c> is <c>false</c>.
        /// </summary>
        public static List<Dictionary<string, object>> CheckPlacedPlanCrops(QaSheetInfo sheet)
        {
            var findings = new List<Dictionary<string, object>>();
            if (sheet == null || sheet.Viewports == null)
                return findings;

            foreach (var vp in sheet.Viewports)
            {
                if (vp == null || !vp.IsPlanView)
                    continue;
                if (!vp.CropBoxActive)
                {
                    findings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "drawing_qa",
                        ["rule"] = "R3",
                        ["severity"] = "error",
                        ["code"] = "DRAWING_QA_UNCROPPED_PLACED_PLAN",
                        ["sheet_key"] = sheet.SyncKey ?? string.Empty,
                        ["sheet_number"] = sheet.SheetNumber ?? string.Empty,
                        ["sync_key"] = vp.SyncKey ?? string.Empty,
                        ["view_key"] = vp.ViewSyncKey ?? string.Empty,
                        ["view_name"] = vp.ViewName ?? string.Empty,
                        ["message"] = $"Plan view '{vp.ViewName}' ('{vp.ViewSyncKey}') placed on sheet '{sheet.SheetNumber}' has CropBoxActive=false."
                    });
                }
            }

            return findings;
        }

        /// <summary>
        /// R4: Flags pairwise overlaps (&gt; <paramref name="overlapToleranceMm2"/>, default 0.5 mm²)
        /// among 2D annotations (<c>TextNote</c>, tags, <c>SpotDimension</c>) in paper mm.
        /// </summary>
        public static List<Dictionary<string, object>> CheckViewAnnotationCollisions(
            string viewSyncKey,
            string viewName,
            IReadOnlyList<QaAnnotationBoxInfo> annotations,
            double overlapToleranceMm2 = DefaultAnnotationOverlapTolMm2)
        {
            var findings = new List<Dictionary<string, object>>();
            if (annotations == null || annotations.Count < 2)
                return findings;

            for (int i = 0; i < annotations.Count; i++)
            {
                var a = annotations[i];
                if (a == null) continue;
                for (int j = i + 1; j < annotations.Count; j++)
                {
                    var b = annotations[j];
                    if (b == null) continue;
                    double area = Rect2D.IntersectionArea(a.PaperBoxMm, b.PaperBoxMm);
                    if (area > overlapToleranceMm2)
                    {
                        findings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "drawing_qa",
                            ["rule"] = "R4",
                            ["severity"] = "warning",
                            ["code"] = "DRAWING_QA_ANNOTATION_OVERLAP",
                            ["view_key"] = viewSyncKey ?? string.Empty,
                            ["view_name"] = viewName ?? string.Empty,
                            ["sync_key"] = a.SyncKey ?? string.Empty,
                            ["other_sync_key"] = b.SyncKey ?? string.Empty,
                            ["kind"] = a.Kind ?? string.Empty,
                            ["other_kind"] = b.Kind ?? string.Empty,
                            ["overlap_mm2"] = Math.Round(area, 2),
                            ["message"] = $"Annotations '{a.SyncKey}' ({a.Kind}) and '{b.SyncKey}' ({b.Kind}) overlap by {area:F2} mm² in view '{viewName}'."
                        });
                    }
                }
            }

            return findings;
        }

        /// <summary>
        /// R5: Flags doors or windows whose view-local bounding box straddles an edge of a cropped
        /// detail/section/elevation view's crop box.
        /// </summary>
        public static List<Dictionary<string, object>> CheckCropClippedOpenings(
            string viewSyncKey,
            string viewName,
            Rect2D cropBoxMm,
            IReadOnlyList<QaOpeningBoxInfo> openings,
            double edgeToleranceMm = DefaultCropEdgeTolMm)
        {
            var findings = new List<Dictionary<string, object>>();
            if (openings == null || openings.Count == 0)
                return findings;

            foreach (var op in openings)
            {
                if (op == null) continue;
                if (Rect2D.StraddlesRectEdge(op.ViewLocalBoxMm, cropBoxMm, edgeToleranceMm))
                {
                    findings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "drawing_qa",
                        ["rule"] = "R5",
                        ["severity"] = "warning",
                        ["code"] = "DRAWING_QA_OPENING_CLIPPED_BY_CROP",
                        ["view_key"] = viewSyncKey ?? string.Empty,
                        ["view_name"] = viewName ?? string.Empty,
                        ["sync_key"] = op.SyncKey ?? string.Empty,
                        ["category"] = op.Category ?? string.Empty,
                        ["opening_box_mm"] = op.ViewLocalBoxMm.ToJsonBounds(),
                        ["crop_box_mm"] = cropBoxMm.ToJsonBounds(),
                        ["message"] = $"Opening '{op.SyncKey}' ({op.Category}) straddles a crop boundary edge in view '{viewName}'."
                    });
                }
            }

            return findings;
        }

        /// <summary>
        /// R6: Flags tracked tags whose live <c>TagText</c> differs from their expected IR <c>measured_text</c>.
        /// </summary>
        public static List<Dictionary<string, object>> CheckTrackedTagTextDrift(
            IReadOnlyList<QaTagTextCheckInfo> tags)
        {
            var findings = new List<Dictionary<string, object>>();
            if (tags == null || tags.Count == 0)
                return findings;

            foreach (var t in tags)
            {
                if (t == null) continue;
                var warn = AssociativeAnnotationHelpers.BuildTagTextDriftWarning(
                    t.SyncKey, t.ExpectedText, t.ActualText, t.Field, t.TagFamily);
                if (warn != null)
                {
                    warn["source"] = "drawing_qa";
                    warn["rule"] = "R6";
                    warn["view_key"] = t.ViewSyncKey ?? string.Empty;
                    findings.Add(warn);
                }
            }

            return findings;
        }

        /// <summary>
        /// R7 / P1: Classifies a door's physical hinge jamb side (<c>"start"</c> or <c>"end"</c>)
        /// relative to its host wall's <paramref name="wallStart"/> -&gt; <paramref name="wallEnd"/> direction.
        /// Returns <c>null</c> for degenerate walls or centered/indeterminate hinge positions.
        /// </summary>
        public static string ClassifyDoorHingeSide(
            (double X, double Y) wallStart,
            (double X, double Y) wallEnd,
            (double X, double Y) doorPos,
            (double X, double Y) hingePos)
        {
            double dx = wallEnd.X - wallStart.X;
            double dy = wallEnd.Y - wallStart.Y;
            double len = Math.Sqrt(dx * dx + dy * dy);
            if (len <= 1e-9)
                return null;

            double ux = dx / len;
            double uy = dy / len;
            double hx = hingePos.X - doorPos.X;
            double hy = hingePos.Y - doorPos.Y;
            double proj = hx * ux + hy * uy;
            if (Math.Abs(proj) <= 1e-6)
                return null;

            return proj < 0.0 ? "start" : "end";
        }

        /// <summary>
        /// R7: Formats extracted door hinge summaries for the <c>drawing_qa</c> report.
        /// </summary>
        public static List<object> BuildDoorHingeSummary(IReadOnlyList<QaDoorHingeInfo> doors)
        {
            var list = new List<object>();
            if (doors == null)
                return list;

            foreach (var d in doors)
            {
                if (d == null) continue;
                var entry = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = d.SyncKey ?? string.Empty,
                    ["element_id"] = d.ElementId,
                    ["level"] = d.Level ?? string.Empty,
                    ["host_wall_sync_key"] = d.HostWallSyncKey,
                    ["hinge_xy_mm"] = d.HingeXyMm.HasValue
                        ? (object)new List<object> { Math.Round(d.HingeXyMm.Value.XMm, 2), Math.Round(d.HingeXyMm.Value.YMm, 2) }
                        : null,
                    ["hinge_side"] = d.HingeSide
                };
                list.Add(entry);
            }

            return list;
        }

        /// <summary>
        /// Builds the standardized <c>drawing_qa</c> RPC payload from collected findings and door hinge summaries.
        /// </summary>
        public static Dictionary<string, object> BuildQaReport(
            int sheetsChecked,
            int viewsChecked,
            IReadOnlyList<Dictionary<string, object>> findings,
            IReadOnlyList<QaDoorHingeInfo> doorHinges = null,
            string documentTitle = null)
        {
            int errors = 0;
            int warnings = 0;
            var findingsOut = new List<object>();

            if (findings != null)
            {
                foreach (var f in findings)
                {
                    if (f == null) continue;
                    string sev = (JsonCodec.GetString(f, "severity", "warning") ?? "warning").Trim().ToLowerInvariant();
                    if (sev == "error") errors++;
                    else warnings++;
                    findingsOut.Add(f);
                }
            }

            var report = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["ok"] = true,
                ["passed"] = errors == 0,
                ["summary"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["errors"] = errors,
                    ["warnings"] = warnings,
                    ["sheets_checked"] = sheetsChecked,
                    ["views_checked"] = viewsChecked
                },
                ["findings"] = findingsOut,
                ["door_hinges"] = BuildDoorHingeSummary(doorHinges)
            };
            if (!string.IsNullOrEmpty(documentTitle))
                report["document"] = documentTitle;

            return report;
        }
    }

    /// <summary>
    /// Revit API collector executing R1–R7 checks on a live <see cref="Document"/> without mutating the model.
    /// </summary>
    internal static class DrawingQa
    {
        public static Dictionary<long, ViewPlan> BuildFloorPlanLookup(Document doc, out ViewPlan fallbackPlan)
        {
            var byLevel = new Dictionary<long, ViewPlan>();
            fallbackPlan = null;
            if (doc == null)
                return byLevel;

            foreach (ViewPlan vp in new FilteredElementCollector(doc).OfClass(typeof(ViewPlan)))
            {
                if (vp == null || !vp.IsValidObject || vp.IsTemplate)
                    continue;
                if (vp.ViewType != ViewType.FloorPlan)
                    continue;
                if (fallbackPlan == null)
                    fallbackPlan = vp;
                if (vp.GenLevel != null && !byLevel.ContainsKey(vp.GenLevel.Id.Value))
                    byLevel[vp.GenLevel.Id.Value] = vp;
            }
            return byLevel;
        }

        /// <summary>
        /// Inspects a door <see cref="FamilyInstance"/>'s plan/fine geometry for its swing <see cref="Arc"/>
        /// and computes its physical hinge XY (mm in IR coordinates) and wall-relative <c>hinge_side</c>.
        /// </summary>
        public static bool TryExtractDoorSwingHinge(
            Document doc,
            FamilyInstance door,
            Dictionary<long, ViewPlan> floorPlansByLevelId,
            ViewPlan fallbackPlanView,
            CoordContext ctx,
            Transform linkXf,
            out (double XMm, double YMm) hingeXyMm,
            out string hingeSide)
        {
            hingeXyMm = default;
            hingeSide = null;
            if (doc == null || door == null || !door.IsValidObject)
                return false;

            ViewPlan planView = null;
            if (floorPlansByLevelId != null &&
                door.LevelId != null && door.LevelId != ElementId.InvalidElementId &&
                floorPlansByLevelId.TryGetValue(door.LevelId.Value, out var matchedPlan))
            {
                planView = matchedPlan;
            }
            planView = planView ?? fallbackPlanView;

            XYZ bestCenterFt = null;
            double bestRadiusFt = 0.0;

            void ScanGeom(GeometryElement geom)
            {
                if (geom == null) return;
                foreach (GeometryObject gObj in geom)
                {
                    if (gObj is Arc arc)
                    {
                        ConsiderArc(arc);
                    }
                    else if (gObj is GeometryInstance gi)
                    {
                        try
                        {
                            var instGeom = gi.GetInstanceGeometry();
                            if (instGeom != null)
                                ScanGeom(instGeom);
                        }
                        catch { }
                    }
                }
            }

            void ConsiderArc(Arc arc)
            {
                if (arc == null || !arc.IsBound)
                    return;
                var normal = arc.Normal;
                if (normal == null || Math.Abs(normal.Z) < 0.9)
                    return;
                double radius = arc.Radius;
                if (radius < 0.5 || radius > 12.0) // ~150 mm to ~3650 mm
                    return;
                double p0 = arc.GetEndParameter(0);
                double p1 = arc.GetEndParameter(1);
                double sweep = Math.Abs(p1 - p0);
                if (sweep < 0.15 || sweep > Math.PI * 1.1)
                    return;
                if (radius > bestRadiusFt)
                {
                    bestRadiusFt = radius;
                    bestCenterFt = arc.Center;
                }
            }

            if (planView != null)
            {
                try
                {
                    var planOpts = new Options { View = planView, IncludeNonVisibleObjects = false };
                    ScanGeom(door.get_Geometry(planOpts));
                }
                catch { }
            }

            if (bestCenterFt == null)
            {
                try
                {
                    var fineOpts = new Options { DetailLevel = ViewDetailLevel.Fine, IncludeNonVisibleObjects = false };
                    ScanGeom(door.get_Geometry(fineOpts));
                }
                catch { }
            }

            if (bestCenterFt == null)
                return false;

            XYZ hingeWorldFt = (linkXf != null && !linkXf.IsIdentity) ? linkXf.OfPoint(bestCenterFt) : bestCenterFt;
            if (ctx != null)
            {
                var (uMm, vMm) = ViewCoordProjector.WorldFeetToPlan(
                    hingeWorldFt.X, hingeWorldFt.Y,
                    ViewCoordProjector.FeetPerMm,
                    ctx.OriginFeet.X, ctx.OriginFeet.Y, ctx.RotationRad);
                hingeXyMm = (Math.Round(uMm, 2), Math.Round(vMm, 2));
            }
            else
            {
                hingeXyMm = (Math.Round(hingeWorldFt.X * ViewCoordProjector.MmPerFoot, 2),
                             Math.Round(hingeWorldFt.Y * ViewCoordProjector.MmPerFoot, 2));
            }

            if (door.Host is Wall hostWall &&
                hostWall.Location is LocationCurve wlc && wlc.Curve != null &&
                door.Location is LocationPoint dlp)
            {
                XYZ w0 = wlc.Curve.GetEndPoint(0);
                XYZ w1 = wlc.Curve.GetEndPoint(1);
                XYZ dp = dlp.Point;
                if (linkXf != null && !linkXf.IsIdentity)
                {
                    w0 = linkXf.OfPoint(w0);
                    w1 = linkXf.OfPoint(w1);
                    dp = linkXf.OfPoint(dp);
                }
                hingeSide = DrawingQaEngine.ClassifyDoorHingeSide(
                    (w0.X, w0.Y),
                    (w1.X, w1.Y),
                    (dp.X, dp.Y),
                    (hingeWorldFt.X, hingeWorldFt.Y));
            }

            return true;
        }

        private static QaSheetInfo CollectSheetInfo(Document doc, ViewSheet sheet)
        {
            var sheetTrack = ElementTracker.TryRead(sheet);
            string sheetKey = !string.IsNullOrEmpty(sheetTrack?.SyncKey)
                ? sheetTrack.SyncKey
                : $"revit/sheet/{sheet.UniqueId}";
            var sheetMeta = ElementTracker.TryReadDrawingMeta(sheet);
            var (originXFt, originYFt) = BimBuilder.ComputeSheetOriginFeet(doc, sheet, sheetMeta?.FrameJson);

            double widthMm = 420.0;
            double heightMm = 297.0;
            var placedTb = BimBuilder.FindSheetTitleBlockInstance(doc, sheet);
            if (placedTb != null)
            {
                var bb = placedTb.get_BoundingBox(sheet);
                if (bb != null)
                {
                    double w = (bb.Max.X - bb.Min.X) * ViewCoordProjector.MmPerFoot;
                    double h = (bb.Max.Y - bb.Min.Y) * ViewCoordProjector.MmPerFoot;
                    if (w > 1.0 && h > 1.0)
                    {
                        widthMm = w;
                        heightMm = h;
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
                            widthMm = w;
                            heightMm = h;
                        }
                    }
                }
            }

            var info = new QaSheetInfo
            {
                SyncKey = sheetKey,
                ElementId = sheet.Id.Value,
                SheetNumber = sheet.SheetNumber ?? string.Empty,
                SheetName = sheet.Name ?? string.Empty,
                WidthMm = widthMm,
                HeightMm = heightMm
            };

            var vpIds = sheet.GetAllViewports();
            if (vpIds == null)
                return info;

            foreach (var vpId in vpIds)
            {
                if (!(doc.GetElement(vpId) is Viewport vp) || !vp.IsValidObject)
                    continue;

                var vpTrack = ElementTracker.TryRead(vp);
                string vpKey = !string.IsNullOrEmpty(vpTrack?.SyncKey)
                    ? vpTrack.SyncKey
                    : $"revit/viewport/{vp.UniqueId}";

                var placedView = vp.ViewId != null ? doc.GetElement(vp.ViewId) as View : null;
                var pvTrack = placedView != null ? ElementTracker.TryRead(placedView) : null;
                string pvKey = !string.IsNullOrEmpty(pvTrack?.SyncKey)
                    ? pvTrack.SyncKey
                    : (placedView != null ? $"revit/view/{placedView.UniqueId}" : string.Empty);

                Outline boxOut = null;
                try { boxOut = vp.GetBoxOutline(); } catch { }
                if (boxOut == null || !DrawingQaEngine.TryBuildSheetRectFromOutline(
                    boxOut.IsEmpty,
                    boxOut.MinimumPoint.X, boxOut.MinimumPoint.Y,
                    boxOut.MaximumPoint.X, boxOut.MaximumPoint.Y,
                    originXFt, originYFt,
                    minSpanMm: 0.0,
                    out var boxRect))
                {
                    continue;
                }

                Rect2D? labelRect = null;
                try
                {
                    var labelOut = vp.GetLabelOutline();
                    if (labelOut != null && DrawingQaEngine.TryBuildSheetRectFromOutline(
                        labelOut.IsEmpty,
                        labelOut.MinimumPoint.X, labelOut.MinimumPoint.Y,
                        labelOut.MaximumPoint.X, labelOut.MaximumPoint.Y,
                        originXFt, originYFt,
                        minSpanMm: 0.1,
                        out var candidate))
                    {
                        labelRect = candidate;
                    }
                }
                catch { }

                bool isPlan = placedView != null &&
                              (placedView.ViewType == ViewType.FloorPlan || placedView.ViewType == ViewType.CeilingPlan);

                info.Viewports.Add(new QaViewportInfo
                {
                    SyncKey = vpKey,
                    ElementId = vp.Id.Value,
                    ViewSyncKey = pvKey,
                    ViewName = placedView?.Name ?? string.Empty,
                    ViewKind = placedView?.ViewType.ToString() ?? string.Empty,
                    BoxMm = boxRect,
                    LabelMm = labelRect,
                    CropBoxActive = placedView != null && placedView.CropBoxActive,
                    IsPlanView = isPlan
                });
            }

            return info;
        }

        /// <summary>
        /// Runs lightweight R1 + R2 + R3 sheet layout checks (for automatic post-apply warnings).
        /// </summary>
        public static List<Dictionary<string, object>> RunSheetLayoutChecks(
            Document doc,
            ISet<long> sheetIds = null)
        {
            var findings = new List<Dictionary<string, object>>();
            if (doc == null)
                return findings;

            foreach (ViewSheet sheet in new FilteredElementCollector(doc).OfClass(typeof(ViewSheet)))
            {
                if (sheet == null || !sheet.IsValidObject || sheet.IsTemplate)
                    continue;
                if (sheetIds != null && sheetIds.Count > 0 && !sheetIds.Contains(sheet.Id.Value))
                    continue;

                var info = CollectSheetInfo(doc, sheet);
                findings.AddRange(DrawingQaEngine.CheckSheetViewportLayout(info));
                findings.AddRange(DrawingQaEngine.CheckSheetViewportLabels(info));
                findings.AddRange(DrawingQaEngine.CheckPlacedPlanCrops(info));
            }

            return findings;
        }

        /// <summary>
        /// Runs the complete read-only R1–R7 drawing QA suite for the <c>drawing_qa</c> RPC action.
        /// </summary>
        public static Dictionary<string, object> RunAll(Document doc, Dictionary<string, object> paramObj)
        {
            if (doc == null)
                throw new InvalidOperationException("No active Revit document is open.");

            string origin = (JsonCodec.GetString(paramObj, "origin", "project_base") ?? "project_base").Trim().ToLowerInvariant();
            var ctx = new CoordContext(doc, new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["units"] = "mm",
                ["coord_system"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["origin"] = origin }
            });

            var expectedTagsOverride = new Dictionary<string, string>(StringComparer.Ordinal);
            if (paramObj != null && paramObj.TryGetValue("expected_tags", out var etObj) && etObj is Dictionary<string, object> etMap)
            {
                foreach (var kv in etMap)
                {
                    if (!string.IsNullOrWhiteSpace(kv.Key) && kv.Value != null)
                        expectedTagsOverride[kv.Key.Trim()] = Convert.ToString(kv.Value, CultureInfo.InvariantCulture);
                }
            }

            var findings = new List<Dictionary<string, object>>();
            int sheetsChecked = 0;
            int viewsChecked = 0;

            // R1, R2, R3 on all sheets
            foreach (ViewSheet sheet in new FilteredElementCollector(doc).OfClass(typeof(ViewSheet)))
            {
                if (sheet == null || !sheet.IsValidObject || sheet.IsTemplate)
                    continue;
                sheetsChecked++;
                var sheetInfo = CollectSheetInfo(doc, sheet);
                findings.AddRange(DrawingQaEngine.CheckSheetViewportLayout(sheetInfo));
                findings.AddRange(DrawingQaEngine.CheckSheetViewportLabels(sheetInfo));
                findings.AddRange(DrawingQaEngine.CheckPlacedPlanCrops(sheetInfo));
            }

            // R4 (2D annotation collisions), R5 (crop cuts), R6 (tag text drift) across 2D views
            var tagChecks = new List<QaTagTextCheckInfo>();
            foreach (View v in new FilteredElementCollector(doc).OfClass(typeof(View)))
            {
                if (v == null || !v.IsValidObject || v.IsTemplate)
                    continue;
                if (v.ViewType != ViewType.FloorPlan &&
                    v.ViewType != ViewType.CeilingPlan &&
                    v.ViewType != ViewType.Section &&
                    v.ViewType != ViewType.Elevation &&
                    v.ViewType != ViewType.Detail &&
                    v.ViewType != ViewType.DraftingView &&
                    v.ViewType != ViewType.DrawingSheet)
                {
                    continue;
                }

                viewsChecked++;
                var vTrack = ElementTracker.TryRead(v);
                string viewKey = !string.IsNullOrEmpty(vTrack?.SyncKey)
                    ? vTrack.SyncKey
                    : $"revit/{v.ViewType.ToString().ToLowerInvariant()}/{v.UniqueId}";

                // R4 & R6: view-specific annotations
                double scale = v is ViewSheet ? 1.0 : Math.Max(1.0, (double)v.Scale);
                XYZ vOrigin = v.Origin ?? XYZ.Zero;
                XYZ vRight = (v.RightDirection != null && v.RightDirection.GetLength() > 1e-6) ? v.RightDirection.Normalize() : XYZ.BasisX;
                XYZ vUp = (v.UpDirection != null && v.UpDirection.GetLength() > 1e-6) ? v.UpDirection.Normalize() : XYZ.BasisY;

                var annBoxes = new List<QaAnnotationBoxInfo>();
                foreach (Element el in new FilteredElementCollector(doc, v.Id).WhereElementIsNotElementType())
                {
                    if (el == null || !el.IsValidObject || !el.ViewSpecific || el.OwnerViewId != v.Id)
                        continue;

                    string annKind = null;
                    string tagText = null;
                    string tagFamily = null;
                    bool isTag = false;

                    if (el is TextNote tn)
                    {
                        annKind = "text_note";
                        tagText = tn.Text;
                    }
                    else if (el is IndependentTag itag)
                    {
                        if (itag.IsOrphaned) continue;
                        annKind = "tag";
                        isTag = true;
                        try { tagText = itag.TagText; } catch { }
                        tagFamily = (doc.GetElement(itag.GetTypeId()) as FamilySymbol)?.FamilyName;
                    }
                    else if (el is RoomTag rt)
                    {
                        if (rt.IsOrphaned) continue;
                        annKind = "room_tag";
                        isTag = true;
                        try { tagText = rt.TagText; } catch { }
                        tagFamily = rt.RoomTagType?.FamilyName;
                    }
                    else if (el is AreaTag atag)
                    {
                        if (atag.IsOrphaned) continue;
                        annKind = "area_tag";
                        isTag = true;
                        try { tagText = atag.TagText; } catch { }
                        tagFamily = atag.AreaTagType?.FamilyName;
                    }
                    else if (el is SpotDimension)
                    {
                        annKind = "spot";
                    }
                    else
                    {
                        continue;
                    }

                    var elTrack = ElementTracker.TryRead(el);
                    string elKey = !string.IsNullOrEmpty(elTrack?.SyncKey)
                        ? elTrack.SyncKey
                        : $"revit/{annKind}/{el.UniqueId}";

                    // R4 box projection into paper mm
                    try
                    {
                        var bb = el.get_BoundingBox(v);
                        if (bb != null && bb.Min != null && bb.Max != null)
                        {
                            var paperRect = ProjectWorldBBoxToViewPaperMm(bb, vOrigin, vRight, vUp, scale);
                            if (paperRect.Width > 0.05 && paperRect.Height > 0.05)
                            {
                                annBoxes.Add(new QaAnnotationBoxInfo
                                {
                                    SyncKey = elKey,
                                    ElementId = el.Id.Value,
                                    Kind = annKind,
                                    Text = tagText,
                                    PaperBoxMm = paperRect
                                });
                            }
                        }
                    }
                    catch { }

                    // R6 tag text drift check
                    if (isTag)
                    {
                        string expectedText = null;
                        string fieldName = null;
                        var drawMeta = ElementTracker.TryReadDrawingMeta(el);
                        if (!string.IsNullOrWhiteSpace(drawMeta?.FrameJson))
                        {
                            expectedText = BimBuilder.TryReadFrameJsonString(drawMeta.FrameJson, "expected_text");
                            fieldName = BimBuilder.TryReadFrameJsonString(drawMeta.FrameJson, "field");
                        }
                        if (expectedTagsOverride.TryGetValue(elKey, out string overrideExp))
                            expectedText = overrideExp;

                        if (!string.IsNullOrWhiteSpace(expectedText))
                        {
                            tagChecks.Add(new QaTagTextCheckInfo
                            {
                                SyncKey = elKey,
                                ElementId = el.Id.Value,
                                ViewSyncKey = viewKey,
                                ExpectedText = expectedText,
                                ActualText = tagText,
                                Field = fieldName,
                                TagFamily = tagFamily
                            });
                        }
                    }
                }

                findings.AddRange(DrawingQaEngine.CheckViewAnnotationCollisions(viewKey, v.Name, annBoxes));

                // R5: Crop-clipped openings on cropped detail/section/elevation views
                if ((v.ViewType == ViewType.Detail || v.ViewType == ViewType.Section || v.ViewType == ViewType.Elevation) &&
                    v.CropBoxActive && v.CropBox != null && v.CropBox.Transform != null)
                {
                    var cb = v.CropBox;
                    var cropRectMm = new Rect2D(
                        cb.Min.X * ViewCoordProjector.MmPerFoot,
                        cb.Min.Y * ViewCoordProjector.MmPerFoot,
                        cb.Max.X * ViewCoordProjector.MmPerFoot,
                        cb.Max.Y * ViewCoordProjector.MmPerFoot);

                    var invXf = cb.Transform.Inverse;
                    var openingFilter = new ElementMulticategoryFilter(new[]
                    {
                        BuiltInCategory.OST_Doors,
                        BuiltInCategory.OST_Windows
                    });
                    var openingBoxes = new List<QaOpeningBoxInfo>();
                    foreach (Element op in new FilteredElementCollector(doc, v.Id)
                        .WhereElementIsNotElementType()
                        .WherePasses(openingFilter))
                    {
                        if (op == null || !op.IsValidObject) continue;
                        BoundingBoxXYZ obb = null;
                        try { obb = op.get_BoundingBox(v) ?? op.get_BoundingBox(null); } catch { }
                        if (obb == null || obb.Min == null || obb.Max == null) continue;

                        var localRectMm = ProjectWorldBBoxIntoTransformMm(obb, invXf);
                        var opTrack = ElementTracker.TryRead(op);
                        string opKey = !string.IsNullOrEmpty(opTrack?.SyncKey)
                            ? opTrack.SyncKey
                            : $"revit/opening/{op.UniqueId}";
                        openingBoxes.Add(new QaOpeningBoxInfo
                        {
                            SyncKey = opKey,
                            ElementId = op.Id.Value,
                            Category = op.Category?.Name ?? string.Empty,
                            ViewLocalBoxMm = localRectMm
                        });
                    }

                    findings.AddRange(DrawingQaEngine.CheckCropClippedOpenings(viewKey, v.Name, cropRectMm, openingBoxes));
                }
            }

            findings.AddRange(DrawingQaEngine.CheckTrackedTagTextDrift(tagChecks));

            // R7: Door hinge summary across floor plans
            var floorPlans = BuildFloorPlanLookup(doc, out var fallbackPlan);
            var doorHinges = new List<QaDoorHingeInfo>();
            foreach (FamilyInstance door in new FilteredElementCollector(doc)
                .OfCategory(BuiltInCategory.OST_Doors)
                .OfClass(typeof(FamilyInstance)))
            {
                if (door == null || !door.IsValidObject || door.ViewSpecific)
                    continue;

                var doorTrack = ElementTracker.TryRead(door);
                string doorKey = !string.IsNullOrEmpty(doorTrack?.SyncKey)
                    ? doorTrack.SyncKey
                    : $"revit/family_instance/{door.Id.Value}";

                string hostWallKey = null;
                if (door.Host is Wall hw)
                {
                    var hwTrack = ElementTracker.TryRead(hw);
                    hostWallKey = !string.IsNullOrEmpty(hwTrack?.SyncKey)
                        ? hwTrack.SyncKey
                        : $"revit/wall/{hw.Id.Value}";
                }

                var lvl = (door.LevelId != null && door.LevelId != ElementId.InvalidElementId)
                    ? doc.GetElement(door.LevelId) as Level
                    : null;

                bool found = TryExtractDoorSwingHinge(
                    doc, door, floorPlans, fallbackPlan, ctx, linkXf: null,
                    out var hingeXyMm, out string hingeSide);

                doorHinges.Add(new QaDoorHingeInfo
                {
                    SyncKey = doorKey,
                    ElementId = door.Id.Value,
                    Level = lvl?.Name ?? string.Empty,
                    HostWallSyncKey = hostWallKey,
                    HingeXyMm = found ? ((double XMm, double YMm)?)hingeXyMm : null,
                    HingeSide = hingeSide
                });
            }

            return DrawingQaEngine.BuildQaReport(sheetsChecked, viewsChecked, findings, doorHinges, doc.Title);
        }

        private static Rect2D ProjectWorldBBoxToViewPaperMm(
            BoundingBoxXYZ bb,
            XYZ viewOrigin,
            XYZ viewRight,
            XYZ viewUp,
            double viewScale)
        {
            double minU = double.PositiveInfinity, minV = double.PositiveInfinity;
            double maxU = double.NegativeInfinity, maxV = double.NegativeInfinity;
            double[] xs = { bb.Min.X, bb.Max.X };
            double[] ys = { bb.Min.Y, bb.Max.Y };
            double[] zs = { bb.Min.Z, bb.Max.Z };
            var xf = bb.Transform;
            bool hasXf = xf != null && !xf.IsIdentity;

            for (int ix = 0; ix < 2; ix++)
            {
                for (int iy = 0; iy < 2; iy++)
                {
                    for (int iz = 0; iz < 2; iz++)
                    {
                        var pt = new XYZ(xs[ix], ys[iy], zs[iz]);
                        if (hasXf) pt = xf.OfPoint(pt);
                        var d = pt - viewOrigin;
                        double uMm = d.DotProduct(viewRight) * ViewCoordProjector.MmPerFoot / viewScale;
                        double vMm = d.DotProduct(viewUp) * ViewCoordProjector.MmPerFoot / viewScale;
                        if (uMm < minU) minU = uMm;
                        if (vMm < minV) minV = vMm;
                        if (uMm > maxU) maxU = uMm;
                        if (vMm > maxV) maxV = vMm;
                    }
                }
            }
            return new Rect2D(minU, minV, maxU, maxV);
        }

        private static Rect2D ProjectWorldBBoxIntoTransformMm(BoundingBoxXYZ bb, Transform invXf)
        {
            double minX = double.PositiveInfinity, minY = double.PositiveInfinity;
            double maxX = double.NegativeInfinity, maxY = double.NegativeInfinity;
            double[] xs = { bb.Min.X, bb.Max.X };
            double[] ys = { bb.Min.Y, bb.Max.Y };
            double[] zs = { bb.Min.Z, bb.Max.Z };
            var xf = bb.Transform;
            bool hasXf = xf != null && !xf.IsIdentity;

            for (int ix = 0; ix < 2; ix++)
            {
                for (int iy = 0; iy < 2; iy++)
                {
                    for (int iz = 0; iz < 2; iz++)
                    {
                        var pt = new XYZ(xs[ix], ys[iy], zs[iz]);
                        if (hasXf) pt = xf.OfPoint(pt);
                        var lp = invXf.OfPoint(pt);
                        double xMm = lp.X * ViewCoordProjector.MmPerFoot;
                        double yMm = lp.Y * ViewCoordProjector.MmPerFoot;
                        if (xMm < minX) minX = xMm;
                        if (yMm < minY) minY = yMm;
                        if (xMm > maxX) maxX = xMm;
                        if (yMm > maxY) maxY = yMm;
                    }
                }
            }
            return new Rect2D(minX, minY, maxX, maxY);
        }
    }
}
