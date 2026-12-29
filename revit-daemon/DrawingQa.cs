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

    internal sealed class QaCalloutHeadInfo
    {
        public string SyncKey { get; set; }
        public long ElementId { get; set; }
        public string CalloutName { get; set; }
        public List<Rect2D> HeadBoxesMm { get; } = new List<Rect2D>();
    }

    internal sealed class QaCalloutObstacleInfo
    {
        public string SyncKey { get; set; }
        public long ElementId { get; set; }
        public string Kind { get; set; }
        public Rect2D PaperBoxMm { get; set; }
        /// <summary>
        /// Optional oriented wall centerline in view paper mm (used on plan views so diagonal walls
        /// are tested against their true thickness strip instead of an inflated AABB).
        /// </summary>
        public (double X0, double Y0, double X1, double Y1)? SegmentMm { get; set; }
        public double SegmentThicknessMm { get; set; }
    }

    /// <summary>
    /// Pure-managed Revit Drawing QA rules engine (R1–R8) with ZERO RevitAPI.dll dependency
    /// so every layout, collision, crop, tag-drift, door-hinge, and callout-head rule is unit-tested headlessly.
    /// </summary>
    internal static class DrawingQaEngine
    {
        public const double DefaultViewportOverlapTolMm2 = 1.0;
        public const double DefaultLabelOverlapTolMm2 = 0.5;
        public const double DefaultAnnotationOverlapTolMm2 = 0.5;
        public const double DefaultCalloutHeadOverlapTolMm2 = 0.5;
        public const double DefaultCalloutHeadMinProtrusionMm = 0.5;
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
        /// R8: Extracts the callout head / leader region(s) strictly outside <paramref name="cropBoxMm"/>
        /// from a callout reference viewer's bounding box <paramref name="viewerBoxMm"/> (both in view paper mm).
        /// Separating head protrusion from the crop boundary prevents false positives against the walls
        /// intentionally framed by the callout crop box.
        /// </summary>
        public static List<Rect2D> ExtractCalloutHeadRects(
            Rect2D viewerBoxMm,
            Rect2D? cropBoxMm,
            double minProtrusionMm = DefaultCalloutHeadMinProtrusionMm)
        {
            var result = new List<Rect2D>();
            if (!cropBoxMm.HasValue)
            {
                if (viewerBoxMm.Area > 0.05)
                    result.Add(viewerBoxMm);
                return result;
            }

            var c = cropBoxMm.Value;
            var v = viewerBoxMm;
            double tol = Math.Max(0.01, minProtrusionMm);

            double protrudeRight = v.MaxX - c.MaxX;
            double protrudeLeft = c.MinX - v.MinX;
            double protrudeTop = v.MaxY - c.MaxY;
            double protrudeBottom = c.MinY - v.MinY;

            bool r = protrudeRight > tol;
            bool l = protrudeLeft > tol;
            bool t = protrudeTop > tol;
            bool b = protrudeBottom > tol;

            if (!r && !l && !t && !b)
                return result;

            // Corner cases (two adjacent protruding sides): localize head zone tightly around the corner
            // along both axes so a top-right callout bubble does not falsely cover the far opposite end
            // of the vertical or horizontal crop edge when geometry extraction falls back.
            if (r && t && !l && !b)
            {
                double band = Math.Max(protrudeRight, protrudeTop);
                double yLo = Math.Max(v.MinY, c.MaxY - band);
                result.Add(new Rect2D(c.MaxX, yLo, v.MaxX, v.MaxY));
                double topX0 = Math.Max(Math.Max(v.MinX, c.MinX), c.MaxX - band);
                if (c.MaxX - topX0 > tol)
                    result.Add(new Rect2D(topX0, c.MaxY, c.MaxX, v.MaxY));
                return result;
            }
            if (r && b && !l && !t)
            {
                double band = Math.Max(protrudeRight, protrudeBottom);
                double yHi = Math.Min(v.MaxY, c.MinY + band);
                result.Add(new Rect2D(c.MaxX, v.MinY, v.MaxX, yHi));
                double botX0 = Math.Max(Math.Max(v.MinX, c.MinX), c.MaxX - band);
                if (c.MaxX - botX0 > tol)
                    result.Add(new Rect2D(botX0, v.MinY, c.MaxX, c.MinY));
                return result;
            }
            if (l && t && !r && !b)
            {
                double band = Math.Max(protrudeLeft, protrudeTop);
                double yLo = Math.Max(v.MinY, c.MaxY - band);
                result.Add(new Rect2D(v.MinX, yLo, c.MinX, v.MaxY));
                double topX1 = Math.Min(Math.Min(v.MaxX, c.MaxX), c.MinX + band);
                if (topX1 - c.MinX > tol)
                    result.Add(new Rect2D(c.MinX, c.MaxY, topX1, v.MaxY));
                return result;
            }
            if (l && b && !r && !t)
            {
                double band = Math.Max(protrudeLeft, protrudeBottom);
                double yHi = Math.Min(v.MaxY, c.MinY + band);
                result.Add(new Rect2D(v.MinX, v.MinY, c.MinX, yHi));
                double botX1 = Math.Min(Math.Min(v.MaxX, c.MaxX), c.MinX + band);
                if (botX1 - c.MinX > tol)
                    result.Add(new Rect2D(c.MinX, v.MinY, botX1, c.MinY));
                return result;
            }

            // General single-side or multi-side decomposition of V \ C into non-overlapping strips
            if (r)
                result.Add(new Rect2D(c.MaxX, v.MinY, v.MaxX, v.MaxY));
            if (l)
                result.Add(new Rect2D(v.MinX, v.MinY, c.MinX, v.MaxY));

            double clampedMinX = Math.Max(v.MinX, c.MinX);
            double clampedMaxX = Math.Min(v.MaxX, c.MaxX);
            if (clampedMaxX - clampedMinX > tol)
            {
                if (t)
                    result.Add(new Rect2D(clampedMinX, c.MaxY, clampedMaxX, v.MaxY));
                if (b)
                    result.Add(new Rect2D(clampedMinX, v.MinY, clampedMaxX, c.MinY));
            }

            return result;
        }

        /// <summary>
        /// Exact intersection area (mm²) between an oriented rectangular wall strip
        /// (<paramref name="seg"/> expanded by <paramref name="thicknessMm"/>/2 along its normal)
        /// and an axis-aligned <see cref="Rect2D"/> via Sutherland-Hodgman polygon clipping.
        /// Eliminates false positives from inflated AABBs on diagonal walls.
        /// </summary>
        public static double ComputeOrientedWallRectOverlapAreaMm2(
            (double X0, double Y0, double X1, double Y1) seg,
            double thicknessMm,
            Rect2D rect)
        {
            if (thicknessMm <= 1e-9 || rect.Area <= 1e-9)
                return 0.0;

            double dx = seg.X1 - seg.X0;
            double dy = seg.Y1 - seg.Y0;
            double len = Math.Sqrt(dx * dx + dy * dy);
            if (len <= 1e-9)
                return 0.0;

            double halfT = 0.5 * thicknessMm;
            double nx = (-dy / len) * halfT;
            double ny = (dx / len) * halfT;

            // CCW quad representing the oriented wall footprint
            var poly = new List<(double X, double Y)>(8)
            {
                (seg.X0 - nx, seg.Y0 - ny),
                (seg.X1 - nx, seg.Y1 - ny),
                (seg.X1 + nx, seg.Y1 + ny),
                (seg.X0 + nx, seg.Y0 + ny)
            };

            poly = ClipPolygonHalfPlane(poly, p => p.X >= rect.MinX, (a, b) =>
            {
                double dx = b.X - a.X;
                double t = Math.Abs(dx) < 1e-12 ? 0.5 : (rect.MinX - a.X) / dx;
                return (rect.MinX, a.Y + t * (b.Y - a.Y));
            });
            if (poly.Count < 3) return 0.0;

            poly = ClipPolygonHalfPlane(poly, p => p.X <= rect.MaxX, (a, b) =>
            {
                double dx = b.X - a.X;
                double t = Math.Abs(dx) < 1e-12 ? 0.5 : (rect.MaxX - a.X) / dx;
                return (rect.MaxX, a.Y + t * (b.Y - a.Y));
            });
            if (poly.Count < 3) return 0.0;

            poly = ClipPolygonHalfPlane(poly, p => p.Y >= rect.MinY, (a, b) =>
            {
                double dy = b.Y - a.Y;
                double t = Math.Abs(dy) < 1e-12 ? 0.5 : (rect.MinY - a.Y) / dy;
                return (a.X + t * (b.X - a.X), rect.MinY);
            });
            if (poly.Count < 3) return 0.0;

            poly = ClipPolygonHalfPlane(poly, p => p.Y <= rect.MaxY, (a, b) =>
            {
                double dy = b.Y - a.Y;
                double t = Math.Abs(dy) < 1e-12 ? 0.5 : (rect.MaxY - a.Y) / dy;
                return (a.X + t * (b.X - a.X), rect.MaxY);
            });
            if (poly.Count < 3) return 0.0;

            double sum = 0.0;
            for (int i = 0; i < poly.Count; i++)
            {
                var p0 = poly[i];
                var p1 = poly[(i + 1) % poly.Count];
                sum += p0.X * p1.Y - p1.X * p0.Y;
            }
            return 0.5 * Math.Abs(sum);
        }

        private static List<(double X, double Y)> ClipPolygonHalfPlane(
            List<(double X, double Y)> input,
            Func<(double X, double Y), bool> inside,
            Func<(double X, double Y), (double X, double Y), (double X, double Y)> intersect)
        {
            var output = new List<(double X, double Y)>(input.Count + 2);
            if (input.Count == 0)
                return output;

            var prev = input[input.Count - 1];
            bool prevInside = inside(prev);
            for (int i = 0; i < input.Count; i++)
            {
                var curr = input[i];
                bool currInside = inside(curr);
                if (currInside)
                {
                    if (!prevInside)
                        output.Add(intersect(prev, curr));
                    output.Add(curr);
                }
                else if (prevInside)
                {
                    output.Add(intersect(prev, curr));
                }
                prev = curr;
                prevInside = currInside;
            }
            return output;
        }

        private static double ComputeObstacleOverlapArea(Rect2D box, QaCalloutObstacleInfo obstacle)
        {
            if (obstacle == null)
                return 0.0;
            if (obstacle.SegmentMm.HasValue && obstacle.SegmentThicknessMm > 1e-6)
                return ComputeOrientedWallRectOverlapAreaMm2(obstacle.SegmentMm.Value, obstacle.SegmentThicknessMm, box);
            return Rect2D.IntersectionArea(box, obstacle.PaperBoxMm);
        }

        /// <summary>
        /// Pure-managed corner selector for <c>ViewSection.CreateCallout</c>: evaluates the 4 opposing
        /// corner diagonals of <paramref name="region"/> (all of which produce the identical callout crop
        /// rectangle) and returns <c>(pt1, pt2)</c> so <c>pt2</c> favors <paramref name="preferredMark"/>
        /// when supplied, or otherwise minimizes overlap between a projected callout head zone and nearby
        /// host walls/annotations (defaulting to bottom-left -&gt; top-right on ties).
        /// </summary>
        public static ((double U, double V) Pt1, (double U, double V) Pt2) SelectBestCalloutDiagonalCorner(
            Rect2D region,
            IReadOnlyList<QaCalloutObstacleInfo> obstacles,
            (double U, double V)? preferredMark = null,
            double headReach = 12.0)
        {
            var candidates = new ((double U, double V) Pt1, (double U, double V) Pt2, Rect2D HeadProbe)[]
            {
                // 0: Top-Right (default preference)
                (
                    (region.MinX, region.MinY),
                    (region.MaxX, region.MaxY),
                    new Rect2D(region.MaxX, region.MaxY - 0.35 * headReach, region.MaxX + headReach, region.MaxY + 0.65 * headReach)
                ),
                // 1: Top-Left
                (
                    (region.MaxX, region.MinY),
                    (region.MinX, region.MaxY),
                    new Rect2D(region.MinX - headReach, region.MaxY - 0.35 * headReach, region.MinX, region.MaxY + 0.65 * headReach)
                ),
                // 2: Bottom-Right
                (
                    (region.MinX, region.MaxY),
                    (region.MaxX, region.MinY),
                    new Rect2D(region.MaxX, region.MinY - 0.65 * headReach, region.MaxX + headReach, region.MinY + 0.35 * headReach)
                ),
                // 3: Bottom-Left
                (
                    (region.MaxX, region.MaxY),
                    (region.MinX, region.MinY),
                    new Rect2D(region.MinX - headReach, region.MinY - 0.65 * headReach, region.MinX, region.MinY + 0.35 * headReach)
                )
            };

            if (preferredMark.HasValue)
            {
                int bestIdx = 0;
                double bestDist2 = double.PositiveInfinity;
                for (int i = 0; i < candidates.Length; i++)
                {
                    double dx = candidates[i].Pt2.U - preferredMark.Value.U;
                    double dy = candidates[i].Pt2.V - preferredMark.Value.V;
                    double d2 = dx * dx + dy * dy;
                    if (d2 < bestDist2 - 1e-9)
                    {
                        bestDist2 = d2;
                        bestIdx = i;
                    }
                }
                return (candidates[bestIdx].Pt1, candidates[bestIdx].Pt2);
            }

            if (obstacles == null || obstacles.Count == 0 || headReach <= 1e-6)
                return (candidates[0].Pt1, candidates[0].Pt2);

            int bestCornerIdx = 0;
            double bestOverlap = double.PositiveInfinity;
            for (int i = 0; i < candidates.Length; i++)
            {
                double score = 0.0;
                foreach (var obs in obstacles)
                {
                    if (obs == null) continue;
                    score += ComputeObstacleOverlapArea(candidates[i].HeadProbe, obs);
                }
                if (score < bestOverlap - 1e-6)
                {
                    bestOverlap = score;
                    bestCornerIdx = i;
                    if (score <= 1e-6)
                        break;
                }
            }

            return (candidates[bestCornerIdx].Pt1, candidates[bestCornerIdx].Pt2);
        }

        /// <summary>
        /// R8: Flags detail callout / reference viewer heads (<c>OST_Viewers</c>) whose protruding
        /// head/leader box overlaps nearby host walls or annotations (<c>RevisionCloud</c>,
        /// <c>IndependentTag</c>, <c>TextNote</c>, <c>SpotDimension</c>, etc.) in paper mm.
        /// </summary>
        public static List<Dictionary<string, object>> CheckCalloutHeadOverlaps(
            string viewSyncKey,
            string viewName,
            IReadOnlyList<QaCalloutHeadInfo> calloutHeads,
            IReadOnlyList<QaCalloutObstacleInfo> obstacles,
            double overlapToleranceMm2 = DefaultCalloutHeadOverlapTolMm2)
        {
            var findings = new List<Dictionary<string, object>>();
            if (calloutHeads == null || calloutHeads.Count == 0 || obstacles == null || obstacles.Count == 0)
                return findings;

            foreach (var head in calloutHeads)
            {
                if (head == null || head.HeadBoxesMm == null || head.HeadBoxesMm.Count == 0)
                    continue;

                foreach (var obs in obstacles)
                {
                    if (obs == null)
                        continue;
                    if (obs.ElementId > 0 && head.ElementId > 0 && obs.ElementId == head.ElementId)
                        continue;
                    if (!string.IsNullOrEmpty(head.SyncKey) &&
                        string.Equals(head.SyncKey, obs.SyncKey, StringComparison.Ordinal))
                    {
                        continue;
                    }

                    double totalOverlap = 0.0;
                    Rect2D worstHeadBox = head.HeadBoxesMm[0];
                    double worstBoxOverlap = -1.0;

                    for (int k = 0; k < head.HeadBoxesMm.Count; k++)
                    {
                        var hb = head.HeadBoxesMm[k];
                        double ov = ComputeObstacleOverlapArea(hb, obs);
                        if (ov > 0.0)
                        {
                            totalOverlap += ov;
                            if (ov > worstBoxOverlap)
                            {
                                worstBoxOverlap = ov;
                                worstHeadBox = hb;
                            }
                        }
                    }

                    if (totalOverlap > overlapToleranceMm2)
                    {
                        string calloutLabel = !string.IsNullOrEmpty(head.CalloutName) ? head.CalloutName : head.SyncKey;
                        findings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "drawing_qa",
                            ["rule"] = "R8",
                            ["severity"] = "warning",
                            ["code"] = "DRAWING_QA_CALLOUT_HEAD_OVERLAP",
                            ["view_key"] = viewSyncKey ?? string.Empty,
                            ["view_name"] = viewName ?? string.Empty,
                            ["sync_key"] = head.SyncKey ?? string.Empty,
                            ["callout_name"] = head.CalloutName ?? string.Empty,
                            ["other_sync_key"] = obs.SyncKey ?? string.Empty,
                            ["other_kind"] = obs.Kind ?? string.Empty,
                            ["overlap_mm2"] = Math.Round(totalOverlap, 2),
                            ["head_box_mm"] = worstHeadBox.ToJsonBounds(),
                            ["other_box_mm"] = obs.PaperBoxMm.ToJsonBounds(),
                            ["message"] = $"Callout head '{calloutLabel}' ('{head.SyncKey}') overlaps {obs.Kind} '{obs.SyncKey}' by {totalOverlap:F2} mm² in view '{viewName}'."
                        });
                    }
                }
            }

            return findings;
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
    /// Revit API collector executing R1–R8 checks on a live <see cref="Document"/> without mutating the model.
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
        /// Runs the complete read-only R1–R8 drawing QA suite for the <c>drawing_qa</c> RPC action.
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

            // Pre-index callout / detail views by parent ViewId and view Name for R8 callout-head checks
            var calloutViewsByParentAndName = new Dictionary<(long ParentId, string Name), View>();
            var calloutViewsByName = new Dictionary<string, View>(StringComparer.OrdinalIgnoreCase);
            foreach (View cv in new FilteredElementCollector(doc).OfClass(typeof(View)))
            {
                if (cv == null || !cv.IsValidObject || cv.IsTemplate)
                    continue;
                bool isCalloutLike = false;
                try { isCalloutLike = cv.IsCallout || cv.ViewType == ViewType.Detail; } catch { }
                if (!isCalloutLike)
                    continue;

                string cname = (cv.Name ?? string.Empty).Trim();
                if (!string.IsNullOrEmpty(cname) && !calloutViewsByName.ContainsKey(cname))
                    calloutViewsByName[cname] = cv;

                try
                {
                    var pid = cv.GetCalloutParentId();
                    if (pid != null && pid != ElementId.InvalidElementId && !string.IsNullOrEmpty(cname))
                    {
                        var key = (pid.Value, cname.ToLowerInvariant());
                        if (!calloutViewsByParentAndName.ContainsKey(key))
                            calloutViewsByParentAndName[key] = cv;
                    }
                }
                catch { }
            }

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

            // R4 (2D annotation collisions), R5 (crop cuts), R6 (tag text drift), R8 (callout head overlaps) across 2D views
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

                // R8: Detail callout / reference viewer head overlaps with host walls & annotations
                if (v.ViewType == ViewType.FloorPlan ||
                    v.ViewType == ViewType.CeilingPlan ||
                    v.ViewType == ViewType.Section ||
                    v.ViewType == ViewType.Elevation ||
                    v.ViewType == ViewType.Detail)
                {
                    var calloutHeads = CollectCalloutHeadsInView(
                        doc, v, vOrigin, vRight, vUp, scale,
                        calloutViewsByParentAndName, calloutViewsByName);
                    if (calloutHeads.Count > 0)
                    {
                        var obstacles = CollectCalloutObstaclesInView(
                            doc, v, vOrigin, vRight, vUp, scale, annBoxes);
                        findings.AddRange(DrawingQaEngine.CheckCalloutHeadOverlaps(
                            viewKey, v.Name, calloutHeads, obstacles));
                    }
                }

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

        private static List<QaCalloutHeadInfo> CollectCalloutHeadsInView(
            Document doc,
            View hostView,
            XYZ vOrigin,
            XYZ vRight,
            XYZ vUp,
            double scale,
            Dictionary<(long ParentId, string Name), View> calloutViewsByParentAndName,
            Dictionary<string, View> calloutViewsByName)
        {
            var result = new List<QaCalloutHeadInfo>();
            var refCalloutIds = new HashSet<long>();
            try
            {
                var rcs = hostView.GetReferenceCallouts();
                if (rcs != null)
                {
                    foreach (var rcid in rcs)
                    {
                        if (rcid != null && rcid != ElementId.InvalidElementId)
                            refCalloutIds.Add(rcid.Value);
                    }
                }
            }
            catch { }

            foreach (Element viewer in new FilteredElementCollector(doc, hostView.Id)
                .OfCategory(BuiltInCategory.OST_Viewers)
                .WhereElementIsNotElementType())
            {
                if (viewer == null || !viewer.IsValidObject || viewer.Id == hostView.Id)
                    continue;

                string vName = (viewer.Name ?? string.Empty).Trim();
                if (string.IsNullOrEmpty(vName))
                    vName = (viewer.get_Parameter(BuiltInParameter.VIEW_NAME)?.AsString() ?? string.Empty).Trim();

                View matchedCallout = null;
                if (!string.IsNullOrEmpty(vName))
                {
                    if (!calloutViewsByParentAndName.TryGetValue((hostView.Id.Value, vName.ToLowerInvariant()), out matchedCallout))
                        calloutViewsByName.TryGetValue(vName, out matchedCallout);
                }

                bool isRefCallout = refCalloutIds.Contains(viewer.Id.Value);
                if (matchedCallout == null && !isRefCallout)
                    continue; // Skip non-callout viewers (e.g. section cut lines & elevation markers)

                BoundingBoxXYZ vbb = null;
                try { vbb = viewer.get_BoundingBox(hostView); } catch { }
                if (vbb == null || vbb.Min == null || vbb.Max == null)
                    continue;

                var viewerBoxMm = ProjectWorldBBoxToViewPaperMm(vbb, vOrigin, vRight, vUp, scale);
                if (viewerBoxMm.Width <= 0.1 || viewerBoxMm.Height <= 0.1)
                    continue;

                Rect2D? cropBoxMm = null;
                if (matchedCallout != null && matchedCallout.IsValidObject && matchedCallout.CropBox != null)
                {
                    try
                    {
                        var cb = matchedCallout.CropBox;
                        if (cb.Min != null && cb.Max != null)
                            cropBoxMm = ProjectWorldBBoxToViewPaperMm(cb, vOrigin, vRight, vUp, scale);
                    }
                    catch { }
                }

                var headRects = TryExtractOutsideCropHeadGeometryPaperMm(
                    viewer, hostView, vOrigin, vRight, vUp, scale, cropBoxMm);
                if (headRects.Count == 0)
                    headRects = DrawingQaEngine.ExtractCalloutHeadRects(viewerBoxMm, cropBoxMm);

                if (headRects.Count == 0)
                    continue;

                string syncKey = null;
                if (matchedCallout != null)
                {
                    var cvTrack = ElementTracker.TryRead(matchedCallout);
                    syncKey = !string.IsNullOrEmpty(cvTrack?.SyncKey)
                        ? cvTrack.SyncKey
                        : $"revit/detail/{matchedCallout.UniqueId}";
                }
                else
                {
                    var vwTrack = ElementTracker.TryRead(viewer);
                    syncKey = !string.IsNullOrEmpty(vwTrack?.SyncKey)
                        ? vwTrack.SyncKey
                        : $"revit/viewer/{viewer.UniqueId}";
                }

                var info = new QaCalloutHeadInfo
                {
                    SyncKey = syncKey,
                    ElementId = viewer.Id.Value,
                    CalloutName = !string.IsNullOrEmpty(matchedCallout?.Name) ? matchedCallout.Name : vName
                };
                info.HeadBoxesMm.AddRange(headRects);
                result.Add(info);
            }

            return result;
        }

        private static List<Rect2D> TryExtractOutsideCropHeadGeometryPaperMm(
            Element viewer,
            View hostView,
            XYZ vOrigin,
            XYZ vRight,
            XYZ vUp,
            double scale,
            Rect2D? cropBoxMm)
        {
            var rects = new List<Rect2D>();
            if (!cropBoxMm.HasValue)
                return rects;

            var crop = cropBoxMm.Value;
            const double outsideTolMm = 0.5;
            double minU = double.PositiveInfinity, minV = double.PositiveInfinity;
            double maxU = double.NegativeInfinity, maxV = double.NegativeInfinity;
            int outsidePts = 0;

            void ConsiderWorldPoint(XYZ pt)
            {
                if (pt == null) return;
                var d = pt - vOrigin;
                double uMm = d.DotProduct(vRight) * ViewCoordProjector.MmPerFoot / scale;
                double vMm = d.DotProduct(vUp) * ViewCoordProjector.MmPerFoot / scale;
                if (double.IsNaN(uMm) || double.IsInfinity(uMm) || double.IsNaN(vMm) || double.IsInfinity(vMm))
                    return;

                bool outside =
                    uMm < crop.MinX - outsideTolMm || uMm > crop.MaxX + outsideTolMm ||
                    vMm < crop.MinY - outsideTolMm || vMm > crop.MaxY + outsideTolMm;
                if (!outside)
                    return;

                if (uMm < minU) minU = uMm;
                if (vMm < minV) minV = vMm;
                if (uMm > maxU) maxU = uMm;
                if (vMm > maxV) maxV = vMm;
                outsidePts++;
            }

            void ScanGeom(GeometryElement geom)
            {
                if (geom == null) return;
                foreach (GeometryObject obj in geom)
                {
                    if (obj is Curve curve)
                    {
                        try
                        {
                            var pts = curve.Tessellate();
                            if (pts != null)
                            {
                                foreach (var p in pts)
                                    ConsiderWorldPoint(p);
                            }
                        }
                        catch { }
                    }
                    else if (obj is PolyLine pl)
                    {
                        try
                        {
                            foreach (var p in pl.GetCoordinates())
                                ConsiderWorldPoint(p);
                        }
                        catch { }
                    }
                    else if (obj is GeometryInstance gi)
                    {
                        try { ScanGeom(gi.GetInstanceGeometry()); } catch { }
                    }
                }
            }

            try
            {
                var opts = new Options { View = hostView, IncludeNonVisibleObjects = false };
                ScanGeom(viewer.get_Geometry(opts));
            }
            catch { }

            if (outsidePts >= 2 && !double.IsInfinity(minU) && !double.IsInfinity(minV))
            {
                var box = new Rect2D(minU, minV, maxU, maxV);
                if (box.Width > 0.2 && box.Height > 0.2)
                    rects.Add(box);
            }

            return rects;
        }

        private static List<QaCalloutObstacleInfo> CollectCalloutObstaclesInView(
            Document doc,
            View hostView,
            XYZ vOrigin,
            XYZ vRight,
            XYZ vUp,
            double scale,
            IReadOnlyList<QaAnnotationBoxInfo> annBoxes)
        {
            var obstacles = new List<QaCalloutObstacleInfo>();

            if (annBoxes != null)
            {
                foreach (var a in annBoxes)
                {
                    if (a == null) continue;
                    obstacles.Add(new QaCalloutObstacleInfo
                    {
                        SyncKey = a.SyncKey,
                        ElementId = a.ElementId,
                        Kind = a.Kind,
                        PaperBoxMm = a.PaperBoxMm
                    });
                }
            }

            // Revision clouds in the host view
            foreach (RevisionCloud rc in new FilteredElementCollector(doc, hostView.Id).OfClass(typeof(RevisionCloud)))
            {
                if (rc == null || !rc.IsValidObject || rc.OwnerViewId != hostView.Id)
                    continue;
                BoundingBoxXYZ bb = null;
                try { bb = rc.get_BoundingBox(hostView); } catch { }
                if (bb == null || bb.Min == null || bb.Max == null)
                    continue;
                var rect = ProjectWorldBBoxToViewPaperMm(bb, vOrigin, vRight, vUp, scale);
                if (rect.Width <= 0.05 || rect.Height <= 0.05)
                    continue;
                var rcTrack = ElementTracker.TryRead(rc);
                obstacles.Add(new QaCalloutObstacleInfo
                {
                    SyncKey = !string.IsNullOrEmpty(rcTrack?.SyncKey) ? rcTrack.SyncKey : $"revit/revision_cloud/{rc.UniqueId}",
                    ElementId = rc.Id.Value,
                    Kind = "revision_cloud",
                    PaperBoxMm = rect
                });
            }

            // Visible walls in the host view
            bool isPlanLike = hostView.ViewType == ViewType.FloorPlan ||
                              hostView.ViewType == ViewType.CeilingPlan ||
                              (hostView.ViewType == ViewType.Detail && Math.Abs((hostView.ViewDirection ?? XYZ.BasisZ).Z) > 0.5);

            foreach (Wall wall in new FilteredElementCollector(doc, hostView.Id).OfClass(typeof(Wall)))
            {
                if (wall == null || !wall.IsValidObject)
                    continue;
                BoundingBoxXYZ wbb = null;
                try { wbb = wall.get_BoundingBox(hostView) ?? wall.get_BoundingBox(null); } catch { }
                if (wbb == null || wbb.Min == null || wbb.Max == null)
                    continue;

                var rect = ProjectWorldBBoxToViewPaperMm(wbb, vOrigin, vRight, vUp, scale);
                if (rect.Width <= 0.05 && rect.Height <= 0.05)
                    continue;

                var wTrack = ElementTracker.TryRead(wall);
                var obs = new QaCalloutObstacleInfo
                {
                    SyncKey = !string.IsNullOrEmpty(wTrack?.SyncKey) ? wTrack.SyncKey : $"revit/wall/{wall.UniqueId}",
                    ElementId = wall.Id.Value,
                    Kind = "wall",
                    PaperBoxMm = rect
                };

                if (isPlanLike && wall.Location is LocationCurve wlc && wlc.Curve is Line wline && wline.IsBound)
                {
                    var p0 = wline.GetEndPoint(0) - vOrigin;
                    var p1 = wline.GetEndPoint(1) - vOrigin;
                    double x0 = p0.DotProduct(vRight) * ViewCoordProjector.MmPerFoot / scale;
                    double y0 = p0.DotProduct(vUp) * ViewCoordProjector.MmPerFoot / scale;
                    double x1 = p1.DotProduct(vRight) * ViewCoordProjector.MmPerFoot / scale;
                    double y1 = p1.DotProduct(vUp) * ViewCoordProjector.MmPerFoot / scale;
                    double thickMm = Math.Max(0.1, wall.Width * ViewCoordProjector.MmPerFoot / scale);
                    obs.SegmentMm = (x0, y0, x1, y1);
                    obs.SegmentThicknessMm = thickMm;
                }

                obstacles.Add(obs);
            }

            return obstacles;
        }
    }
}
